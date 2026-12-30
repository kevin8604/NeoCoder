import { readFileSync } from "node:fs";
import { gzipSync } from "node:zlib";
import assert from "node:assert/strict";

const dist = new URL("../dist/", import.meta.url);
const html = readFileSync(new URL("index.html", dist), "utf8");
const scripts = new Set();
for (const [tag] of html.matchAll(/<(?:script|link)\b[^>]*>/gi)) {
  if (!tag.startsWith("<script") && !tag.includes("modulepreload")) continue;
  const file = tag.match(/(?:src|href)=["']\/?([^"']+\.js)["']/)?.[1];
  if (file) scripts.add(file);
}
assert.ok(scripts.size, "No entry script detected");
const files = Array.from(scripts, path => readFileSync(new URL(path, dist)));
const bytes = files.reduce((n, file) => n + file.length, 0);
const compressed = files.reduce((n, file) => n + gzipSync(file).length, 0);
console.log(`Entry JS including preloads: ${bytes} bytes, ${compressed} gzip`);
assert.ok(bytes <= 768 * 1024, "Startup JavaScript exceeded 768 KiB");
