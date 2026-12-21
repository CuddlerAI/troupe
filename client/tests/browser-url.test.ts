import assert from "node:assert/strict";
import test from "node:test";
import { normalizeBrowserInput, safeBrowserUrl } from "../src/browser-url";

test("validated browser URLs are absolute HTTP or HTTPS addresses with a host", () => {
  for (const [input, href] of [
    ["HTTPS://GitHub.COM:443/path", "https://github.com/path"],
    ["http://LOCALHOST:80", "http://localhost/"],
    ["http://work.localhost:3000/report", "http://work.localhost:3000/report"],
    ["https://127.0.0.1", "https://127.0.0.1/"],
    ["http://[::1]:8080", "http://[::1]:8080/"],
    ["http://10.10.0.1", "http://10.10.0.1/"],
    ["https://example.com/report%20one", "https://example.com/report%20one"],
  ]) assert.equal(safeBrowserUrl(input), href);
  for (const input of [
    null, undefined, 42, {}, "", "linear.app", "http:example.com", "http://", "https:///path", "https://?q=host",
    " https://localhost", "https://local host", "http://example.com/\t", "http://example.com/\u007f",
    "http://example.com/\u0085", "https://example.com\\host", "https://user@localhost", "http://:pass@localhost",
    "https://user:pass@example.com",
  ]) assert.equal(safeBrowserUrl(input), undefined, JSON.stringify(input));
});

test("address input preserves explicit web protocols and selects defaults for hosts", () => {
  for (const [input, href] of [
    [" https://LOCALHOST ", "https://localhost/"],
    ["HTTP://GITHUB.COM", "http://github.com/"],
    ["localhost:3000", "http://localhost:3000/"],
    ["LOCALHOST", "http://localhost/"],
    ["preview.localhost/path", "http://preview.localhost/path"],
    ["dev.local:443", "http://dev.local:443/"],
    ["192.168.1.8:8080", "http://192.168.1.8:8080/"],
    ["[::1]", "http://[::1]/"],
    ["[2001:db8::1]:8080/log", "http://[2001:db8::1]:8080/log"],
    ["devbox:8080?q=test", "http://devbox:8080/?q=test"],
    [" github.com ", "https://github.com/"],
    ["linear.app/workspace", "https://linear.app/workspace"],
    ["github.com:80", "https://github.com:80/"],
    ["example.com/a:b?from=http://localhost", "https://example.com/a:b?from=http://localhost"],
  ]) assert.equal(normalizeBrowserInput(input), href, input);
});

test("empty hostname labels are rejected in both explicit URLs and address input", () => {
  for (const host of [".", "..", ".com", "foo..bar", "example.com..", "%2eexample.com", "a%2E%2Eb.local"]) {
    const message = "Reject empty labels in the parsed hostname for " + host;
    assert.equal(safeBrowserUrl("http://" + host), undefined, message);
    assert.equal(normalizeBrowserInput("https://" + host), undefined, message);
    assert.equal(normalizeBrowserInput(host), undefined, message);
  }
  assert.equal(safeBrowserUrl("https://example.com./"), "https://example.com./");
  assert.equal(normalizeBrowserInput("example.com."), "https://example.com./");
  assert.equal(normalizeBrowserInput("preview.localhost."), "http://preview.localhost./");
});

test("IPv4 shorthand uses HTTP and preserves the requested port, path and query", () => {
  for (const host of ["127.1", "127.0.1", "2130706433", "0x7f000001", "0177.1"]) {
    assert.equal(normalizeBrowserInput(host), "http://127.0.0.1/", "Use HTTP for the parsed IPv4 address " + host);
    assert.equal(normalizeBrowserInput(host + ":443/debug?q=1"), "http://127.0.0.1:443/debug?q=1",
      "Preserve the input port, path and query when adding HTTP to " + host);
    assert.equal(normalizeBrowserInput("https://" + host + ":8080"), "https://127.0.0.1:8080/",
      "Preserve the explicit protocol for " + host);
  }
});

test("non-web schemes, incomplete addresses and embedded credentials never become navigable", () => {
  for (const input of [
    "file:///etc/passwd", "javascript:alert(1)", "JaVaScRiPt:alert(1)", "data:text/html,hello",
    "about:blank", "electron://app", "chrome://settings", "devtools://devtools", "mailto:dev@example.com",
    "ftp://example.com", "ws://localhost", "custom:thing", "https:/example.com", "https://user:pass@host",
    "http://exa\nmple.com", "http://example.com/path\\part", "//example.com",
  ]) {
    assert.equal(normalizeBrowserInput(input), undefined, input);
    assert.equal(safeBrowserUrl(input), undefined, input);
  }
  for (const input of [
    "", "   ", "example.com/a b", "example.com/a\u0001b", "example.com:abc", "devbox:65536",
    "user@example.com", "[::1", "example.com\\path", "/path", "?q=word", "#section",
  ]) assert.equal(normalizeBrowserInput(input), undefined, input);
});
