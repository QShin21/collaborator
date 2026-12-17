import { describe, it } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { uiRoot } from "./helpers";

const MAX_BYTES = 400 * 1024;
const EXTERNAL_URL_RE =
  /(?:src|href)\s*=\s*["']?https?:\/\/|url\(\s*["']?https?:\/\/|@import\s+(?:url\()?["']?https?:\/\//i;
const DISALLOWED_EVAL_RE = /\beval\s*\(|\bnew\s+Function\b/;

describe("Built single-file HTML artifacts (10.9)", () => {
  for (const name of ["panel.html", "home.html"]) {
    it(`verifies ui/dist/${name} constraints`, () => {
      const filePath = path.join(uiRoot, "dist", name);
      assert.ok(fs.existsSync(filePath), `${filePath} must exist`);
      const content = fs.readFileSync(filePath, "utf8");
      const size = fs.statSync(filePath).size;

      assert.ok(content.startsWith("<!doctype html>"), `${name} must start with <!doctype html>`);
      assert.doesNotMatch(content, EXTERNAL_URL_RE, `${name} must not reference external http(s) resources`);
      assert.doesNotMatch(content, DISALLOWED_EVAL_RE, `${name} must not use eval() or new Function`);
      assert.ok(size <= MAX_BYTES, `${name} size ${size} exceeds 400 KB limit`);

      // Verify sandbox/security boundaries: no innerHTML, insertAdjacentHTML, document.write, fetch, localStorage.
      assert.doesNotMatch(content, /\.innerHTML\b|insertAdjacentHTML\b|document\.write\b/);
      assert.doesNotMatch(content, /\blocalStorage\b|\bsessionStorage\b|\bindexedDB\b/);
      assert.doesNotMatch(content, /\bwindow\.open\s*\(/);
    });
  }

  it("produces self-contained preview page ui/.cache/dev/index.html", () => {
    const previewPath = path.join(uiRoot, ".cache/dev/index.html");
    assert.ok(fs.existsSync(previewPath), "preview page must be built");
    const content = fs.readFileSync(previewPath, "utf8");
    assert.ok(content.startsWith("<!doctype html>"));
    assert.ok(content.includes("__COLLAB_DEV_DATA__"));
    assert.ok(content.includes("panel.drift-reviewed"));
    assert.ok(content.includes("home.overview-needs-models"));
    assert.ok(content.includes("home.settings-needs-consent"));
    assert.ok(content.includes("home.settings-shared-key"));
    assert.doesNotMatch(content, EXTERNAL_URL_RE);
  });
});
