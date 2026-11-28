import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import zlib from 'node:zlib';
import { build, createServer } from 'vite';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const ROOT = path.resolve(__dirname, '..');
const DIST_DIR = path.join(ROOT, 'dist');
const STAGING_DIR = path.join(DIST_DIR, '.staging');

const ICON_SIZES = [16, 32, 48, 128];

function crc32(buf) {
  let crc = 0xffffffff;
  for (let i = 0; i < buf.length; i += 1) {
    crc ^= buf[i];
    for (let bit = 0; bit < 8; bit += 1) {
      crc = (crc >>> 1) ^ (crc & 1 ? 0xedb88320 : 0);
    }
  }
  return (crc ^ 0xffffffff) >>> 0;
}

function pngChunk(type, data) {
  const typeBuf = Buffer.from(type, 'ascii');
  const lenBuf = Buffer.alloc(4);
  lenBuf.writeUInt32BE(data.length, 0);
  const crcBuf = Buffer.alloc(4);
  crcBuf.writeUInt32BE(crc32(Buffer.concat([typeBuf, data])), 0);
  return Buffer.concat([lenBuf, typeBuf, data, crcBuf]);
}

/**
 * Generates a crisp, deterministic RGBA PNG icon (OpenDing accent #1d5bd6 rounded badge
 * with a clean white check dot) so Chrome/Firefox/Safari packages are self-contained.
 */
function createIconPng(size) {
  const raw = Buffer.alloc((size * 4 + 1) * size);
  const radius = size * 0.24;
  const center = (size - 1) / 2;

  for (let y = 0; y < size; y += 1) {
    const rowOffset = y * (size * 4 + 1);
    raw[rowOffset] = 0; // PNG filter type 0 (None)
    for (let x = 0; x < size; x += 1) {
      const px = rowOffset + 1 + x * 4;
      const dx = Math.max(0, Math.abs(x - center) - (center - radius));
      const dy = Math.max(0, Math.abs(y - center) - (center - radius));
      const distCorner = Math.hypot(dx, dy);

      if (distCorner <= radius) {
        // Inside rounded square: OpenDing accent #1d5bd6
        const distCenter = Math.hypot(x - center, y - center);
        const innerRing = distCenter >= size * 0.19 && distCenter <= size * 0.28;
        if (innerRing) {
          raw[px] = 255;
          raw[px + 1] = 255;
          raw[px + 2] = 255;
          raw[px + 3] = 255;
        } else {
          raw[px] = 0x1d;
          raw[px + 1] = 0x5b;
          raw[px + 2] = 0xd6;
          raw[px + 3] = 255;
        }
      } else {
        raw[px] = 0;
        raw[px + 1] = 0;
        raw[px + 2] = 0;
        raw[px + 3] = 0;
      }
    }
  }

  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(size, 0);
  ihdr.writeUInt32BE(size, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 6; // color type RGBA
  ihdr[10] = 0;
  ihdr[11] = 0;
  ihdr[12] = 0;

  const idat = zlib.deflateSync(raw, { level: 9 });
  const signature = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);

  return Buffer.concat([
    signature,
    pngChunk('IHDR', ihdr),
    pngChunk('IDAT', idat),
    pngChunk('IEND', Buffer.alloc(0)),
  ]);
}

async function loadManifestModule() {
  const server = await createServer({
    root: ROOT,
    logLevel: 'silent',
    server: { middlewareMode: true },
    appType: 'custom',
  });
  try {
    return await server.ssrLoadModule('/src/manifest.ts');
  } finally {
    await server.close();
  }
}

export async function buildAllTargets() {
  const pkg = JSON.parse(fs.readFileSync(path.join(ROOT, 'package.json'), 'utf8'));
  const version = typeof pkg.version === 'string' ? pkg.version : '0.1.0';

  const { BROWSER_TARGETS, buildManifest, validateManifest } = await loadManifestModule();

  fs.rmSync(DIST_DIR, { recursive: true, force: true });

  await build({
    root: ROOT,
    configFile: path.join(ROOT, 'vite.config.ts'),
    logLevel: 'warn',
    build: {
      outDir: STAGING_DIR,
      emptyOutDir: true,
    },
  });

  const iconsDir = path.join(STAGING_DIR, 'icons');
  fs.mkdirSync(iconsDir, { recursive: true });
  for (const size of ICON_SIZES) {
    fs.writeFileSync(path.join(iconsDir, `icon-${size}.png`), createIconPng(size));
  }

  for (const target of BROWSER_TARGETS) {
    const targetDir = path.join(DIST_DIR, target);
    fs.cpSync(STAGING_DIR, targetDir, { recursive: true });

    const manifest = buildManifest(target, version);
    const errors = validateManifest(manifest, target);
    if (errors.length > 0) {
      throw new Error(`Invalid ${target} manifest:\n- ${errors.join('\n- ')}`);
    }

    fs.writeFileSync(
      path.join(targetDir, 'manifest.json'),
      `${JSON.stringify(manifest, null, 2)}\n`,
      'utf8',
    );
  }

  fs.rmSync(STAGING_DIR, { recursive: true, force: true });
  return BROWSER_TARGETS;
}

const invokedDirectly =
  process.argv[1] && path.resolve(process.argv[1]) === path.resolve(__filename);

if (invokedDirectly) {
  const targets = await buildAllTargets();
  console.log(`Built OpenDing Web Clipper MV3 targets: ${targets.join(', ')}`);
}
