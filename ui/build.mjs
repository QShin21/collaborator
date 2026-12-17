import * as esbuild from "esbuild";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const rootDir = path.dirname(fileURLToPath(import.meta.url));
const pkg = JSON.parse(fs.readFileSync(path.join(rootDir, "package.json"), "utf8"));
const appVersion = String(pkg.version ?? "0.1.0");

function asciiSort(a, b) {
  return a < b ? -1 : a > b ? 1 : 0;
}

function escapeInlineScript(code) {
  return code.replace(/<\/script/gi, "<\\/script");
}

function escapeInlineStyle(css) {
  return css.replace(/<\/style/gi, "<\\/style");
}

function escapeJsonForScript(obj) {
  return JSON.stringify(obj)
    .replace(/</g, "\\u003c")
    .replace(/>/g, "\\u003e")
    .replace(/&/g, "\\u0026")
    .replace(/\u2028/g, "\\u2028")
    .replace(/\u2029/g, "\\u2029");
}

async function bundleScript(entryPoint, minify) {
  const result = await esbuild.build({
    entryPoints: [entryPoint],
    bundle: true,
    write: false,
    format: "iife",
    target: ["es2022"],
    platform: "browser",
    minify,
    charset: "utf8",
    legalComments: "none",
    define: {
      __APP_VERSION__: JSON.stringify(appVersion),
    },
  });
  return result.outputFiles[0].text;
}

async function bundleCss(files, minify) {
  const combined = files
    .map((f) => fs.readFileSync(path.join(rootDir, f), "utf8"))
    .join("\n");
  const transformed = await esbuild.transform(combined, {
    loader: "css",
    minify,
    charset: "utf8",
    target: ["es2022"],
  });
  return transformed.code;
}

function renderTemplate(templatePath, replacements) {
  let html = fs.readFileSync(path.join(rootDir, templatePath), "utf8");
  for (const [token, value] of Object.entries(replacements)) {
    html = html.replace(token, () => value);
  }
  return html.replace(/\r\n/g, "\n");
}

function ensureDir(dirPath) {
  fs.mkdirSync(dirPath, { recursive: true });
}

async function buildPages() {
  const panelEntry = path.join(rootDir, "src/panel/main.ts");
  const homeEntry = path.join(rootDir, "src/home/main.ts");
  const devEntry = path.join(rootDir, "dev/mock-host.ts");

  if (!fs.existsSync(panelEntry) || !fs.existsSync(homeEntry)) {
    return null;
  }

  ensureDir(path.join(rootDir, "dist"));

  const [panelJs, panelCss, homeJs, homeCss] = await Promise.all([
    bundleScript(panelEntry, true),
    bundleCss(["src/styles/tokens.css", "src/styles/base.css", "src/styles/panel.css", "src/styles/home.css"], true),
    bundleScript(homeEntry, true),
    bundleCss(["src/styles/tokens.css", "src/styles/base.css", "src/styles/home.css"], true),
  ]);

  const panelHtml = renderTemplate("src/panel.html", {
    "/*__STYLE__*/": escapeInlineStyle(panelCss),
    "/*__SCRIPT__*/": escapeInlineScript(panelJs),
  });
  const homeHtml = renderTemplate("src/home.html", {
    "/*__STYLE__*/": escapeInlineStyle(homeCss),
    "/*__SCRIPT__*/": escapeInlineScript(homeJs),
  });

  fs.writeFileSync(path.join(rootDir, "dist/panel.html"), panelHtml, "utf8");
  fs.writeFileSync(path.join(rootDir, "dist/home.html"), homeHtml, "utf8");

  if (fs.existsSync(devEntry)) {
    ensureDir(path.join(rootDir, ".cache/dev"));
    const fixturesDir = path.join(rootDir, "fixtures");
    const fixtureNames = fs
      .readdirSync(fixturesDir)
      .filter((name) => name.endsWith(".json"))
      .sort(asciiSort);
    const fixtures = {};
    for (const fileName of fixtureNames) {
      const key = fileName.slice(0, -5);
      fixtures[key] = JSON.parse(fs.readFileSync(path.join(fixturesDir, fileName), "utf8"));
    }

    const [devJs, devCss] = await Promise.all([
      bundleScript(devEntry, false),
      bundleCss(["dev/preview.css"], false),
    ]);

    const payload = {
      appVersion,
      pages: { panel: panelHtml, home: homeHtml },
      fixtures,
    };

    const previewHtml = renderTemplate("dev/preview.html", {
      "/*__STYLE__*/": escapeInlineStyle(devCss),
      "/*__DATA__*/": `window.__COLLAB_DEV_DATA__ = ${escapeJsonForScript(payload)};`,
      "/*__SCRIPT__*/": escapeInlineScript(devJs),
    });
    fs.writeFileSync(path.join(rootDir, ".cache/dev/index.html"), previewHtml, "utf8");
  }

  return { panelBytes: Buffer.byteLength(panelHtml, "utf8"), homeBytes: Buffer.byteLength(homeHtml, "utf8") };
}

async function buildTests() {
  const outDir = path.join(rootDir, ".cache/tests");
  fs.rmSync(outDir, { recursive: true, force: true });
  ensureDir(outDir);

  const testsDir = path.join(rootDir, "tests");
  if (!fs.existsSync(testsDir)) return;

  const entries = fs
    .readdirSync(testsDir)
    .filter((name) => name.endsWith(".test.ts"))
    .sort(asciiSort)
    .map((name) => path.join(testsDir, name));

  if (entries.length === 0) return;

  await esbuild.build({
    entryPoints: entries,
    bundle: true,
    outdir: outDir,
    outExtension: { ".js": ".mjs" },
    format: "esm",
    target: ["node22"],
    platform: "node",
    define: {
      __APP_VERSION__: JSON.stringify(appVersion),
    },
  });
}

const wantsTests = process.argv.includes("--tests");
if (wantsTests) {
  await buildPages();
  await buildTests();
} else {
  const built = await buildPages();
  if (!built) {
    throw new Error("Entry files src/panel/main.ts and src/home/main.ts are required to build.");
  }
}
