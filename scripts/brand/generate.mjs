// Writes the brand assets from the tokens in DESIGN.md. The shapes of the mark
// are here; every colour, line width and position on the social images is a token.
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { chromium } from "playwright";
import { parse } from "yaml";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const require = createRequire(import.meta.url);
const tokens = parse(readFileSync(join(root, "DESIGN.md"), "utf8").split(/^---$/m)[1]);

const token = (path) => {
  const value = path.split(".").reduce((node, key) => node?.[key], tokens);
  if (value === undefined) throw new Error(`DESIGN.md has no token ${path}`);
  return typeof value === "string" && value.startsWith("{") ? token(value.slice(1, -1)) : value;
};
const number = (path) => Number.parseFloat(token(path));
const space = (name) => number(`spacing.${name}`);

const grid = space("grid");
const stroke = space("stroke");
const cut = stroke + 2 * space("gap");

// --- Geometry ---------------------------------------------------------------

const ring = { x: 554, y: 325, r: 254 };
const eyelet = { x: 754, y: 474, r: 80 };
const frontKey = { x: 368, y: 528, r: 112, turn: 14 };
const backKey = { x: 256, y: 496, r: 112, turn: 34 };
const wheel = { x: 746, y: 745, r: 50, spoke: 98 };

const at = ({ x, y, r }, degrees, radius = r) => {
  const angle = (degrees * Math.PI) / 180;
  return `${Math.round(x + radius * Math.cos(angle))} ${Math.round(y + radius * Math.sin(angle))}`;
};
const arc = (circle, from, to) => `M${at(circle, from)}A${circle.r} ${circle.r} 0 0 1 ${at(circle, to)}`;
const spokes = (circle, end) => [30, 90, 150, 210, 270, 330].map((a) => `M${at(circle, a)}L${at(circle, a, end)}`).join("");

// A key in outline, hanging from the centre of its bow.
const key = ({ x, y, r, turn }) => {
  const neck = Math.round(Math.sqrt(r * r - 46 * 46));
  return `<path transform="translate(${x} ${y}) rotate(${turn})" d="M46 ${neck}A${r} ${r} 0 1 0 -46 ${neck}V366L0 412L46 372V332L16 304L46 274V244L16 216L46 186Z"/>`;
};
const vault = `<rect x="530" y="534" width="446" height="422" rx="68"/>`;

// A mask that hides what a part passes behind, and a gap around it.
const mask = (id, shapes) => `<mask id="${id}" maskUnits="userSpaceOnUse" x="-${stroke}" y="0" width="${grid + 2 * stroke}" height="${grid}">
      <path fill="#fff" d="M-${stroke} 0H${grid + stroke}V${grid}H-${stroke}z"/>
      <g stroke="#000" stroke-width="${cut}" stroke-linejoin="round">${shapes}</g>
    </mask>`;

const mark = (ink, accent) => `<defs>
    ${mask("behind-front-key", `${key(frontKey)}<circle cx="${ring.x}" cy="${ring.y}" r="${ring.r}" fill="none"/>`)}
    ${mask("behind-ring", `<path fill="none" d="${arc(ring, 136.5, 176.5)}${arc(ring, -1.6, 38.4)}"/>`)}
    ${mask("behind-vault", `<path fill="none" d="${arc(frontKey, -40.2, 79.8)}"/>${vault}`)}
  </defs>
  <g transform="translate(47 30) scale(0.94)" fill="none" stroke="${ink}" stroke-width="${stroke}" stroke-linejoin="round">
    <g id="back-key" mask="url(#behind-front-key)">${key(backKey)}</g>
    <g id="front-key" mask="url(#behind-ring)">${key(frontKey)}</g>
    <circle id="ring" cx="${ring.x}" cy="${ring.y}" r="${ring.r}" mask="url(#behind-vault)"/>
    <path id="eyelet" mask="url(#behind-ring)" d="M${eyelet.x - eyelet.r} 534V${eyelet.y}A${eyelet.r} ${eyelet.r} 0 0 1 ${eyelet.x + eyelet.r} ${eyelet.y}V534"/>
    <g id="vault">${vault}<rect x="604" y="608" width="284" height="274" rx="32" stroke-width="32"/><path stroke-width="56" d="M888 676H976M888 814H976"/></g>
    <g id="wheel" stroke="${accent}" stroke-width="30" stroke-linecap="round"><circle cx="${wheel.x}" cy="${wheel.y}" r="${wheel.r}"/><path d="${spokes(wheel, wheel.spoke)}"/></g>
  </g>`;

// The favicon's own drawing: fewer parts and a heavier line.
const tile = () => {
  const [paper, ink, line] = [token("components.favicon.backgroundColor"), token("components.favicon.textColor"), space("stroke-tile")];
  const box = `<rect x="452" y="470" width="416" height="396" rx="84"`;
  return `<rect width="${grid}" height="${grid}" rx="${number("components.favicon.rounded")}" fill="${paper}"/>
  <g fill="none" stroke="${ink}" stroke-width="${line}" stroke-linecap="round" stroke-linejoin="round">
    <path id="ring" d="M310 505A232 232 0 1 1 718 451"/>
    <path id="key" d="M310 505L192 850M232 734L306 766"/>
    ${box} stroke="${paper}" stroke-width="${line * 1.9}"/>
    ${box} id="vault" fill="${paper}"/>
  </g>
  <circle id="wheel" cx="660" cy="668" r="80" fill="${token("components.favicon-wheel.backgroundColor")}"/>`;
};

const social = (component, suffix) => {
  const [width, height] = ["width", "height"].map((side) => number(`components.${component}${suffix}.${side}`));
  const [left, top] = [(width - number("components.social-image.width")) / 2, (height - number("components.social-image.height")) / 2];
  const ink = token(`components.${component}${suffix}.textColor`);
  const accent = token(`components.mark-wheel${suffix}.textColor`);
  const [barWidth, barHeight] = ["width", "height"].map((side) => number(`components.accent-bar${suffix}.${side}`));
  const face = (name) => {
    const { fontFamily, fontSize, fontWeight, letterSpacing = "0em" } = token(`typography.${name}`);
    return `font-family="${fontFamily}" font-size="${Number.parseFloat(fontSize)}" font-weight="${fontWeight}" letter-spacing="${letterSpacing}"`;
  };
  const x = space("social-text-x");
  const lineHeight = number("typography.tagline.fontSize") * token("typography.tagline.lineHeight");
  const tagline = ["Linux logins that live in", "OpenBao, not on the disk."]
    .map((line, index) => `<tspan x="${x}" y="${space("social-tagline-baseline") + index * lineHeight}">${line}</tspan>`)
    .join("");
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${width} ${height}" width="${width}" height="${height}">
  <rect width="${width}" height="${height}" fill="${token(`components.${component}${suffix}.backgroundColor`)}"/>
  <g transform="translate(${left} ${top})">
    <svg x="${space("social-mark-x")}" y="${space("social-mark-y")}" width="${space("social-mark")}" height="${space("social-mark")}" viewBox="0 0 ${grid} ${grid}">${mark(ink, accent)}</svg>
    <text x="${x}" y="${space("social-wordmark-baseline")}" ${face("wordmark")} fill="${ink}">vault-keyring</text>
    <rect x="${x}" y="${space("social-accent-bar-y")}" width="${barWidth}" height="${barHeight}" rx="${Math.min(number(`components.accent-bar${suffix}.rounded`), barHeight / 2)}" fill="${token(`components.accent-bar${suffix}.backgroundColor`)}"/>
    <text ${face("tagline")} fill="${token(`components.social-tagline${suffix}.textColor`)}">${tagline}</text>
  </g>
</svg>`;
};

// The picture in the documentation: each machine's private store, and one shared store.
const stores = { width: 1200, height: 600 };
const storesDiagram = () => {
  const [ink, soft, accent, paper] = ["ink", "text-2", "primary", "paper"].map((name) => token(`colors.${name}`));
  const label = (x, y, text, size = 24, attributes = "") => `<text x="${x}" y="${y}" text-anchor="middle" font-family="Geist" font-size="${size}" fill="${ink}" ${attributes}>${text}</text>`;
  const box = (x, y, width, height, attributes = "") => `<rect x="${x}" y="${y}" width="${width}" height="${height}" rx="16" fill="#FFFFFF" stroke="${ink}" stroke-width="3" ${attributes}/>`;
  const machine = (x, name) => `${box(x, 110, 250, 370)}${label(x + 125, 158, name, 26, 'font-weight="600"')}
    ${label(x + 125, 215, "gh, docker, …", 22)}<path d="M${x + 125} 234V291" stroke="${soft}" stroke-width="3" marker-end="url(#arrow)"/>
    ${box(x + 25, 303, 200, 74)}${label(x + 125, 348, "vault-keyring", 22, 'style="font-family:Geist Mono"')}
    ${label(x + 125, 434, "Nothing on disk", 20)}`;
  const store = (y, title, note, attributes) => `${box(450, y, 300, 100, attributes)}${label(600, y + 44, title, 23, 'font-weight="600"')}${label(600, y + 76, note, 20)}`;
  const line = (d, color, width = 3) => `<path d="${d}" fill="none" stroke="${color}" stroke-width="${width}"/>`;
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${stores.width} ${stores.height}" width="${stores.width}" height="${stores.height}">
  <defs><marker id="arrow" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="5" markerHeight="5" orient="auto"><path d="M0 0L10 5L0 10z" fill="${soft}"/></marker></defs>
  <rect width="${stores.width}" height="${stores.height}" fill="${paper}"/>
  ${box(420, 50, 360, 500, `style="fill:none" stroke-dasharray="2 10" stroke-linecap="round"`)}${label(600, 100, "OpenBao", 28, 'font-weight="600"')}
  ${line("M285 340H360V200H450", soft)}${line("M285 340H450", accent, 6)}${line("M915 340H840V480H750", soft)}${line("M915 340H750", accent, 6)}
  ${machine(60, "Machine one")}${machine(890, "Machine two")}
  ${store(150, "Private store", "only machine one")}${store(290, "Shared store", "both machines", `style="stroke:${accent};stroke-width:6"`)}${store(430, "Private store", "only machine two")}
</svg>`;
};

// --- Files ------------------------------------------------------------------

const square = (body) => `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${grid} ${grid}" role="img" aria-labelledby="title">
  <title id="title">vault-keyring</title>
  ${body}
</svg>
`;
// Written together at the end, so that a browser that fails to start changes nothing.
const assets = new Map();
for (const [name, suffix] of [["logo", ""], ["logo-dark", "-dark"]]) {
  assets.set(`docs/user/assets/${name}.svg`, square(mark(token(`components.mark${suffix}.textColor`), token(`components.mark-wheel${suffix}.textColor`))));
}
assets.set("docs/user/assets/favicon.svg", square(tile()));

const fontFace = (family, name) => {
  const files = join(dirname(require.resolve(`@fontsource-variable/${name}/package.json`)), "files");
  return `@font-face{font-family:"${family}";src:url(${pathToFileURL(join(files, `${name}-latin-wght-normal.woff2`))});font-weight:100 900}`;
};
const style = `${fontFace("Geist", "geist")}${fontFace("Geist Mono", "geist-mono")}body{margin:0}svg{display:block}`;

const scratch = mkdtempSync(join(tmpdir(), "vault-keyring-brand-"));
const browser = await chromium.launch();
try {
  const page = await browser.newPage();
  for (const [path, body] of [
    ["docs/user/assets/social-image.png", social("social-image", "")],
    ["docs/user/assets/stores.png", storesDiagram()],
    ["docs/brand/social-preview.png", social("social-preview", "")],
    ["docs/brand/social-preview-dark.png", social("social-preview", "-dark")],
  ]) {
    const file = join(scratch, "page.html");
    writeFileSync(file, `<!doctype html><meta charset="utf-8"><style>${style}</style>${body}`);
    const [width, height] = body.match(/viewBox="0 0 (\d+) (\d+)"/).slice(1).map(Number);
    await page.setViewportSize({ width, height });
    await page.goto(pathToFileURL(file).href);
    await page.evaluate(() => document.fonts.ready);
    assets.set(path, await page.screenshot());
  }
} finally {
  await browser.close();
  rmSync(scratch, { recursive: true, force: true });
}
for (const [path, content] of assets) {
  writeFileSync(join(root, path), content);
  console.log(`wrote ${path}`);
}
