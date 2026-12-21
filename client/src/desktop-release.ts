import { gt, prerelease, valid } from "semver";
import type { DesktopRelease } from "./desktop-updater-api";
import { safeHttpsUrl } from "./external-link";

const releases = "https://github.com/CuddlerAI/troupe/releases";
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

function validTag(tag: unknown): tag is string {
  return typeof tag === "string" && ((tag.startsWith("v") && isVersion(tag.slice(1))) || legacyTag.test(tag));
}

function assets(value: unknown, keys: string[]): value is Record<string, DesktopRelease["asset"]> {
  return record(value, keys) && Object.values(value).every(asset =>
    record(asset, ["filename", "sha256", "size"]) &&
    typeof asset.filename === "string" && /^[a-zA-Z0-9][a-zA-Z0-9._-]*$/.test(asset.filename) && !asset.filename.includes("..") &&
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
}

export function releaseRequest({ currentVersion, platform, baseUrl }: ReleaseSource, targetTag?: string) {
  if (!platforms.includes(platform)) throw new UpdateError("Installers are only available for Apple silicon and Intel Macs.");
  if (!isVersion(currentVersion)) throw new UpdateError("Invalid desktop version.");
  if (targetTag !== undefined && !validTag(targetTag)) throw new UpdateError("Invalid release tag.");
  const base = checkSource(baseUrl ?? releases);
  const path = targetTag ? "/download/" + targetTag : "/latest/download";
  return { currentVersion, platform, targetTag, base, url: base + path + "/release-manifest.json" };
}

export function releasePage(tag: string, baseUrl = releases) {
  if (!validTag(tag)) throw new UpdateError("Invalid release tag.");
  const base = checkSource(baseUrl);
  return (safeHttpsUrl(base) ? base : releases) + "/tag/" + tag;
}

export function selectRelease(data: unknown, request: ReturnType<typeof releaseRequest>): DesktopRelease | undefined {
  const { currentVersion, platform, targetTag, base } = request;
  const { desktop, ...release } = validate(data, targetTag);
  if (!targetTag && (release.channel !== "stable" || prerelease(release.version) || !gt(release.version, currentVersion))) return;
  const asset = Object.freeze({ ...desktop[platform] });
  return Object.freeze({ ...release, asset, downloadUrl: base + "/download/" + release.tag + "/" + asset.filename,
    releaseUrl: releasePage(release.tag, base) });
}
