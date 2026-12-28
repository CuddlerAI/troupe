import { gt, prerelease, valid } from "semver";
import type { DesktopRelease } from "./desktop-updater-api";
import { safeHttpsUrl } from "./external-link";

declare const __TROUPE_RELEASE_REPO__: string;
export const publicReleaseRepo = "CuddlerAI/troupe";
export const defaultReleaseRepo = typeof __TROUPE_RELEASE_REPO__ === "undefined" ? publicReleaseRepo : __TROUPE_RELEASE_REPO__;
const legacyTag = /^trp-([a-z][a-z0-9-]*)-[a-f0-9]{12}$/;
const platforms = ["darwin-arm64", "darwin-x64"];
const targets = ["x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl", "aarch64-apple-darwin", "x86_64-apple-darwin"];
const manifestFields = ["version", "channel", "tag", "publishedAt", "notes", "contractVersion", "desktop", "trp"];

export class UpdateError extends Error {}

function record(value: unknown, keys: string[]): value is Record<string, unknown> {
  return !!value && typeof value === "object" && Object.keys(value).length === keys.length && keys.every(key => Object.hasOwn(value, key));
}

function isVersion(value: unknown): value is string {
  return typeof value === "string" && valid(value) === value && !value.includes("+");
}

export function validTag(tag: unknown): tag is string {
  return typeof tag === "string" && ((tag.startsWith("v") && isVersion(tag.slice(1))) || legacyTag.test(tag));
}

export function validFilename(name: unknown): name is string {
  return typeof name === "string" && /^[a-zA-Z0-9][a-zA-Z0-9._-]*$/.test(name) && !name.includes("..");
}

function assets(value: unknown, keys: string[]): value is Record<string, DesktopRelease["asset"]> {
  return record(value, keys) && Object.values(value).every(asset =>
    record(asset, ["filename", "sha256", "size"]) &&
    validFilename(asset.filename) &&
    typeof asset.sha256 === "string" && /^[0-9a-f]{64}$/.test(asset.sha256) &&
    typeof asset.size === "number" && Number.isSafeInteger(asset.size) && asset.size > 0);
}

function validate(value: unknown, targetTag?: string) {
  if (!record(value, manifestFields)) throw new UpdateError("Invalid release manifest.");
  const { version, tag, channel, publishedAt, contractVersion, notes, desktop, trp } = value;
  if (!isVersion(version) || !validTag(tag) || (targetTag !== undefined && targetTag !== tag)
    || typeof channel !== "string" || !/^[a-z][a-z0-9-]*$/.test(channel)
    || (tag.startsWith("v") ? tag !== "v" + version : legacyTag.exec(tag)?.[1] !== channel)
    || typeof publishedAt !== "string" || !Number.isFinite(Date.parse(publishedAt))
    || new Date(publishedAt).toISOString() !== publishedAt.replace(/Z$/, ".000Z")
    || typeof contractVersion !== "string" || !/^sha256:[0-9a-f]{16}$/.test(contractVersion)
    || typeof notes !== "string" || !notes.trim()
    || !assets(desktop, platforms) || !Object.values(desktop).every(asset => asset.filename.endsWith(".dmg")) || !assets(trp, targets)) {
    throw new UpdateError("Invalid release manifest. Check the release tag and installer details.");
  }
  return { version, tag, channel, publishedAt, contractVersion, notes, desktop };
}

function checkSource(base: string) {
  const local = /^http:\/\/(?:127\.0\.0\.1|localhost)(?::\d+)?(?:\/|$)/.test(base);
  if ((!local && !/^https:\/\//.test(base)) || /[\\?#\s]/.test(base) || !URL.canParse(base)) {
    throw new UpdateError("Use an HTTPS update source.");
  }
  const url = new URL(base);
  if (url.username || url.password) throw new UpdateError("Use an HTTPS update source without credentials.");
  return url.href.replace(/\/+$/, "");
}

export interface ReleaseSource {
  currentVersion: string;
  platform: string;
  baseUrl?: string;
  releaseRepo?: string;
}

function githubReleases(repo: string) {
  if (!/^[a-zA-Z0-9._-]+\/[a-zA-Z0-9._-]+$/.test(repo) || repo.includes("..") || repo.split("/").includes(".")) {
    throw new UpdateError("Invalid release repository. Use owner/repo.");
  }
  return "https://github.com/" + repo + "/releases";
}

export function releaseRequest({ currentVersion, platform, baseUrl, releaseRepo = defaultReleaseRepo }: ReleaseSource, targetTag?: string) {
  if (!platforms.includes(platform)) throw new UpdateError("Installers are only available for Apple silicon and Intel Macs.");
  if (!isVersion(currentVersion)) throw new UpdateError("Invalid desktop version.");
  if (targetTag !== undefined && !validTag(targetTag)) throw new UpdateError("Invalid release tag.");
  const base = checkSource(baseUrl ?? githubReleases(releaseRepo));
  const repo = baseUrl === undefined ? releaseRepo : undefined;
  const path = targetTag ? "/download/" + targetTag : "/latest/download";
  return { currentVersion, platform, targetTag, base, repo, url: base + path + "/release-manifest.json" };
}

export function releasePage(tag: string, baseUrl?: string, releaseRepo = defaultReleaseRepo) {
  if (!validTag(tag)) throw new UpdateError("Invalid release tag.");
  const base = checkSource(baseUrl ?? githubReleases(releaseRepo));
  return (safeHttpsUrl(base) ? base : githubReleases(publicReleaseRepo)) + "/tag/" + tag;
}

function desktopRelease(base: string, release: Omit<DesktopRelease, "downloadUrl" | "releaseUrl">): DesktopRelease {
  const asset = Object.freeze({ ...release.asset });
  return Object.freeze({ ...release, asset, downloadUrl: base + "/download/" + release.tag + "/" + asset.filename,
    releaseUrl: releasePage(release.tag, base) });
}

export function selectRelease(data: unknown, request: ReturnType<typeof releaseRequest>): DesktopRelease | undefined {
  const { currentVersion, platform, targetTag, base } = request;
  const { desktop, ...release } = validate(data, targetTag);
  if (!targetTag && (release.channel !== "stable" || prerelease(release.version) || !gt(release.version, currentVersion))) return;
  return desktopRelease(base, { ...release, asset: desktop[platform] });
}

function utcTimestamp(value: unknown): value is string {
  return typeof value === "string" && /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z$/.test(value)
    && Number.isFinite(Date.parse(value)) && new Date(value).toISOString().slice(0, 19) === value.slice(0, 19);
}

export function previewMetadata(data: unknown, tag: string, platform: string) {
  if (!record(data, ["tagName", "body", "publishedAt", "isDraft", "assets"]) || data.isDraft !== false
    || data.tagName !== tag || !utcTimestamp(data.publishedAt) || typeof data.body !== "string" || !Array.isArray(data.assets)) {
    throw new UpdateError("Invalid preview release. Check the tag, publication date and draft status.");
  }
  const version = tag.slice(1);
  const prefix = prerelease(version)?.[0]?.toString();
  const channel = prefix && prefix !== "dev" && prefix !== "stable" && /^[a-z][a-z0-9-]*$/.test(prefix) ? prefix : "preview";
  const filename = "Troupe-" + version + "-" + platform + ".dmg";
  const suffix = "-" + platform + ".dmg";
  const installers = data.assets.filter(asset => typeof asset?.name === "string" && asset.name.endsWith(suffix));
  if (data.assets.some(asset => asset?.name === "release-manifest.json")) throw new UpdateError("Could not read the published release manifest.");
  if (!installers.length) throw new UpdateError("This preview does not include an installer for " + platform + ".");
  const { name, size, digest } = installers[0];
  if (installers.length !== 1 || name !== filename || !Number.isSafeInteger(size) || size <= 0) {
    throw new UpdateError("Invalid or conflicting preview installer for " + platform + ".");
  }
  return { version, tag, channel, publishedAt: data.publishedAt, notes: data.body.trim() || tag, filename, size, digest };
}

export function selectPreview(info: ReturnType<typeof previewMetadata>, sums: string, request: ReturnType<typeof releaseRequest>) {
  const { filename, size, digest, ...release } = info;
  const entries = new Map<string, string>();
  for (const line of sums.replace(/\r?\n$/, "").split(/\r?\n/)) {
    const match = /^([a-fA-F0-9]{64})  (.+)$/.exec(line);
    if (!match || !validFilename(match[2]) || entries.has(match[2])) throw new UpdateError("Invalid or duplicate SHA256SUMS entry.");
    if (match[2].endsWith("-" + request.platform + ".dmg") && match[2] !== filename) {
      throw new UpdateError("Conflicting preview installer in SHA256SUMS.");
    }
    entries.set(match[2], match[1].toLowerCase());
  }
  const sha256 = entries.get(filename);
  if (!sha256) throw new UpdateError("SHA256SUMS does not include an installer for " + request.platform + ".");
  if (digest != null && (typeof digest !== "string" || digest.toLowerCase() !== "sha256:" + sha256)) {
    throw new UpdateError("Preview installer digest does not match SHA256SUMS.");
  }
  return desktopRelease(request.base, { ...release, asset: { filename, size, sha256 } });
}
