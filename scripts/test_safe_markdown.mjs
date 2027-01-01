import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import vm from "node:vm";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "..");
const require = createRequire(import.meta.url);

// Resolve React, ReactDOMServer, and TypeScript from apps/explorer/ui/node_modules
const uiRequire = createRequire(path.join(repoRoot, "apps/explorer/ui/package.json"));
const React = uiRequire("react");
const ReactDOMServer = uiRequire("react-dom/server");
const ts = uiRequire("typescript");

// Compile SafeMarkdown.tsx in memory with zero external build step
const srcPath = path.join(repoRoot, "packages/ui/src/SafeMarkdown.tsx");
const src = fs.readFileSync(srcPath, "utf8");
const transpiled = ts.transpileModule(src, {
  compilerOptions: {
    module: ts.ModuleKind.CommonJS,
    target: ts.ScriptTarget.ES2022,
    jsx: ts.JsxEmit.React,
    esModuleInterop: true,
  },
}).outputText;

const mod = { exports: {} };
const sandboxRequire = (id) => {
  if (id === "react") return React;
  if (id === "./icons") {
    return {
      Check: () => React.createElement("span", null, "ok"),
      Copy: () => React.createElement("span", null, "cp"),
    };
  }
  return require(id);
};
vm.runInNewContext(
  `(function(exports, require, module){${transpiled}\n})`,
  { console, URL, window: undefined, navigator: undefined }
)(mod.exports, sandboxRequire, mod);

const { SafeMarkdown, isSafeHref } = mod.exports;

// 1. Test isSafeHref policy directly
assert.equal(isSafeHref("https://example.com/a"), true);
assert.equal(isSafeHref("http://127.0.0.1:48800/guide"), true);
assert.equal(isSafeHref("/explorer"), true);
assert.equal(isSafeHref("#section-1"), true);
assert.equal(isSafeHref("mailto:test@example.com"), true);
assert.equal(isSafeHref("//evil.example/x"), false);
assert.equal(isSafeHref("javascript:alert(1)"), false);
assert.equal(isSafeHref("java\nscript:alert(1)"), false);
assert.equal(isSafeHref("  JaVa\tScRiPt:alert(1)"), false);
assert.equal(isSafeHref("vbscript:msgbox(1)"), false);
assert.equal(isSafeHref("data:text/html,<script>alert(1)</script>"), false);

// 2. Test SafeMarkdown static HTML output against harmless XSS & edge fixtures
const longLabel = "L".repeat(120);
const fixture = [
  "# Heading <script>alert(1)</script>",
  "",
  'Plain text with <img src=x onerror=alert(1)> and quotes "\' and & ampersand.',
  "",
  "[bad-js](javascript:alert(1))",
  "[bad-nl](java\nscript:alert(1))",
  "[bad-data](data:text/html,hi)",
  "[good-https](https://example.com/path?a=1&b=2)",
  "[good-rel](/explorer/supply)",
  "",
  `Unicode test: 日本語 🚀 ${longLabel}`,
].join("\n");

const html = ReactDOMServer.renderToStaticMarkup(
  React.createElement(SafeMarkdown, { markdown: fixture })
);

assert.equal(/<script\b/i.test(html), false, "Must never emit <script> element");
assert.equal(/<img\b/i.test(html), false, "Must never emit <img> element");
assert.equal(/onerror=/i.test(html), true, "Literal text should remain escaped inside prose");
assert.equal(/&lt;script&gt;alert\(1\)&lt;\/script&gt;/.test(html), true, "Angle brackets must be escaped");
assert.equal(/href="javascript:/i.test(html), false, "Must block javascript: href");
assert.equal(/href="data:/i.test(html), false, "Must block data: href");
assert.equal(/href="https:\/\/example\.com\/path\?a=1&amp;b=2"/.test(html), true, "Must keep valid https href escaped");
assert.equal(/href="\/explorer\/supply"/.test(html), true, "Must keep safe relative href");
assert.equal(html.includes("日本語 🚀"), true, "Must preserve Unicode");
assert.equal(html.includes(longLabel), true, "Must preserve 120-char labels");
assert.equal(html.includes("&quot;"), true, "Must escape double quotes");

console.log("SAFE_MARKDOWN_XSS_TESTS_OK");
