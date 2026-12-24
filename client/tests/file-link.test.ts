import assert from "node:assert/strict";
import test from "node:test";
import { formatLineBadge, parseFileLink } from "../src/file-link";

test("rejects external URLs, dangerous schemes, protocol-relative paths and pure anchors", () => {
  const rejected: unknown[] = [
    null,
    undefined,
    42,
    "",
    "   ",
    " https://example.com/a.md ",
    "https://example.com/doc.md",
    "http://example.com/doc.md#L10",
    "HTTPS://example.com/doc.md",
    "mailto:rd@example.com",
    "javascript:void(0)",
    "JavaScript:alert(1)",
    "javascript:123",
    "data:text/plain,hello",
    "vbscript:msgbox(1)",
    "blob:https://example.com/id",
    "about:blank",
    "tel:12345",
    "tel:123-456",
    "ftp://example.com/file.txt",
    "ssh://host/repo",
    "custom:opaque",
    "custom:123",
    "CUSTOM:123",
    "SIP:5060",
    "CALLTO:12345",
    "HTTP:80",
    "TCP:443",
    "file:relative.txt",
    "file:10",
    "FILE:10",
    "File:foo.txt",
    "file:/tmp/a.md",
    "com.example:payload:10",
    "FILE:x:10",
    "README:x:10",
    "app.ts:70:5:9",
    "app.ts:0:5",
    "app.ts:70:0",
    "//example.com/shared.js",
    "#overview",
    "#L70-L84",
    "docs/bad\nline.md",
    "file:///tmp/bad%ZZ.md",
    "file:///tmp/bad%00.md",
  ];
  for (const input of rejected) {
    assert.equal(parseFileLink(input), null, `Expected ${JSON.stringify(input)} to be rejected`);
  }
});

test("parses local file:// URLs with UTF-8 decoding and keeps remote file:// hosts for backend rejection", () => {
  const hanName = "\u{8bbe}\u{8ba1} \u{6587}\u{6863}.md";
  const encodedHan = encodeURIComponent("\u{8bbe}\u{8ba1}") + "%20" + encodeURIComponent("\u{6587}\u{6863}") + ".md";
  const local = parseFileLink(`file:///work/docs/${encodedHan}#L12-L20`);
  assert.deepEqual(local, {
    target: `/work/docs/${hanName}`,
    rawHref: `file:///work/docs/${encodedHan}#L12-L20`,
    startLine: 12,
    endLine: 20,
    kindHint: "file",
  });

  const localhost = parseFileLink("FILE://LOCALHOST/Users/dev/my%20app/src/index.tsx:70-84");
  assert.deepEqual(localhost, {
    target: "/Users/dev/my app/src/index.tsx",
    rawHref: "FILE://LOCALHOST/Users/dev/my%20app/src/index.tsx:70-84",
    startLine: 70,
    endLine: 84,
    kindHint: "code",
  });

  const remote = parseFileLink("file://other-host/work/report.md#L10");
  assert.deepEqual(remote, {
    target: "file://other-host/work/report.md",
    rawHref: "file://other-host/work/report.md#L10",
    startLine: 10,
    kindHint: "file",
  });
});

test("extracts line numbers and ranges across hash and colon forms while distinguishing filenames from schemes", () => {
  assert.deepEqual(parseFileLink("client/src/markdown.tsx#L70"), {
    target: "client/src/markdown.tsx",
    rawHref: "client/src/markdown.tsx#L70",
    startLine: 70,
    kindHint: "code",
  });
  assert.deepEqual(parseFileLink("client/src/markdown.tsx#L70-L84"), {
    target: "client/src/markdown.tsx",
    rawHref: "client/src/markdown.tsx#L70-L84",
    startLine: 70,
    endLine: 84,
    kindHint: "code",
  });
  assert.deepEqual(parseFileLink("client/src/markdown.tsx#L70-84"), {
    target: "client/src/markdown.tsx",
    rawHref: "client/src/markdown.tsx#L70-84",
    startLine: 70,
    endLine: 84,
    kindHint: "code",
  });
  assert.deepEqual(parseFileLink("client/src/markdown.tsx#70"), {
    target: "client/src/markdown.tsx",
    rawHref: "client/src/markdown.tsx#70",
    startLine: 70,
    kindHint: "code",
  });
  assert.deepEqual(parseFileLink("markdown.tsx:70"), {
    target: "markdown.tsx",
    rawHref: "markdown.tsx:70",
    startLine: 70,
    kindHint: "code",
  });
  assert.deepEqual(parseFileLink("src/app.ts:70-84"), {
    target: "src/app.ts",
    rawHref: "src/app.ts:70-84",
    startLine: 70,
    endLine: 84,
    kindHint: "code",
  });
  assert.deepEqual(parseFileLink("app.ts:70:5"), {
    target: "app.ts",
    rawHref: "app.ts:70:5",
    startLine: 70,
    kindHint: "code",
  });
  assert.deepEqual(parseFileLink("Makefile:12"), {
    target: "Makefile",
    rawHref: "Makefile:12",
    startLine: 12,
    kindHint: "file",
  });
  assert.deepEqual(parseFileLink("README:10"), {
    target: "README",
    rawHref: "README:10",
    startLine: 10,
    kindHint: "file",
  });
  assert.deepEqual(parseFileLink("LICENSE:5"), {
    target: "LICENSE",
    rawHref: "LICENSE:5",
    startLine: 5,
    kindHint: "file",
  });
  assert.deepEqual(parseFileLink("Dockerfile:3-8"), {
    target: "Dockerfile",
    rawHref: "Dockerfile:3-8",
    startLine: 3,
    endLine: 8,
    kindHint: "file",
  });

  const invertedHash = parseFileLink("src/app.ts#L84-L70");
  assert.equal(invertedHash?.target, "src/app.ts");
  assert.equal(invertedHash?.startLine, undefined);
  assert.equal(invertedHash?.endLine, undefined);

  const zeroHash = parseFileLink("src/app.ts#L0");
  assert.equal(zeroHash?.target, "src/app.ts");
  assert.equal(zeroHash?.startLine, undefined);

  assert.equal(parseFileLink("app.ts:84-70"), null);
  assert.equal(parseFileLink("app.ts:0"), null);

  for (const invalidColon of ["src/app.ts:0:5", "src/app.ts:70:0", "src/app.ts:84-70", "src/app.ts:0-10"]) {
    const parsed = parseFileLink(invalidColon);
    assert.equal(parsed?.target, invalidColon, `Expected ${invalidColon} not to be mis-split`);
    assert.equal(parsed?.startLine, undefined, `Expected ${invalidColon} not to produce a startLine`);
    assert.equal(parsed?.endLine, undefined, `Expected ${invalidColon} not to produce an endLine`);
  }

  assert.equal(formatLineBadge(70), ":70");
  assert.equal(formatLineBadge(70, 70), ":70");
  assert.equal(formatLineBadge(70, 84), ":70-84");
  assert.equal(formatLineBadge(undefined), null);
});

test("infers folder, image, code and file kindHint for absolute and relative paths", () => {
  assert.equal(parseFileLink("oss-snapshot-preview/")?.kindHint, "folder");
  assert.equal(parseFileLink("oss-snapshot-preview")?.kindHint, "folder");
  assert.equal(parseFileLink("/work/troupe/")?.kindHint, "folder");
  assert.equal(parseFileLink("visual-qa-1280x800.png")?.kindHint, "image");
  assert.equal(parseFileLink("shots/card.WEBP")?.kindHint, "image");
  assert.equal(parseFileLink("icons/logo.svg")?.kindHint, "image");
  assert.equal(parseFileLink("crates/trp/src/control/explorer.rs")?.kindHint, "code");
  assert.equal(parseFileLink("Cargo.toml")?.kindHint, "code");
  assert.equal(parseFileLink("./plan.md")?.kindHint, "file");
  assert.equal(parseFileLink("../CONTRIBUTING.md")?.kindHint, "file");
  assert.equal(parseFileLink("LICENSE")?.kindHint, "file");
  assert.equal(parseFileLink("Makefile")?.kindHint, "file");
  assert.equal(parseFileLink("README")?.kindHint, "file");
  assert.equal(parseFileLink("Dockerfile")?.kindHint, "file");
  assert.equal(parseFileLink(".gitignore")?.kindHint, "file");
  assert.equal(parseFileLink("/etc/hosts")?.kindHint, "file");
});
