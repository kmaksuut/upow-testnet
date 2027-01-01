// Zero-dependency minimal QR Code (Model 2, Byte mode, EC Level L, Versions 1..=6) SVG matrix generator.
// Covers standard ASCII / Bech32m addresses up to 134 bytes (U-PoW `ut21...` addresses are ~87 chars).

const CAP_L = [0, 17, 32, 53, 78, 106, 134];
const TOTAL_CW = [0, 26, 44, 70, 100, 134, 172];
const EC_CW = [0, 7, 10, 15, 20, 26, 18]; // per block
const BLOCKS = [0, 1, 1, 1, 1, 1, 2];
const ALIGN_POS: number[][] = [[], [], [6, 18], [6, 22], [6, 26], [6, 30], [6, 34]];

const GF_EXP = new Uint8Array(512);
const GF_LOG = new Uint8Array(256);
(() => {
  let x = 1;
  for (let i = 0; i < 255; i++) {
    GF_EXP[i] = x;
    GF_LOG[x] = i;
    x <<= 1;
    if (x & 0x100) x ^= 0x11d;
  }
  for (let i = 255; i < 512; i++) GF_EXP[i] = GF_EXP[i - 255];
})();

function gfMul(a: number, b: number): number {
  return a === 0 || b === 0 ? 0 : GF_EXP[GF_LOG[a] + GF_LOG[b]];
}

function rsGenerator(degree: number): number[] {
  let poly = [1];
  for (let i = 0; i < degree; i++) {
    const next = new Array(poly.length + 1).fill(0);
    for (let j = 0; j < poly.length; j++) {
      next[j] ^= poly[j];
      next[j + 1] ^= gfMul(poly[j], GF_EXP[i]);
    }
    poly = next;
  }
  return poly;
}

function rsRemainder(data: number[], ecLen: number): number[] {
  const gen = rsGenerator(ecLen);
  const rem = new Array(ecLen).fill(0);
  for (const byte of data) {
    const factor = byte ^ rem.shift()!;
    rem.push(0);
    for (let i = 0; i < ecLen; i++) {
      rem[i] ^= gfMul(gen[i + 1], factor);
    }
  }
  return rem;
}

function encodeData(text: string): { version: number; codewords: number[] } | null {
  const bytes = new TextEncoder().encode(text);
  let version = 0;
  for (let v = 1; v <= 6; v++) {
    if (bytes.length <= CAP_L[v]) {
      version = v;
      break;
    }
  }
  if (version === 0) return null;

  const bits: number[] = [];
  const push = (val: number, len: number) => {
    for (let i = len - 1; i >= 0; i--) bits.push((val >>> i) & 1);
  };
  push(0b0100, 4); // byte mode
  push(bytes.length, 8);
  for (const b of bytes) push(b, 8);

  const dataCwCount = TOTAL_CW[version] - EC_CW[version] * BLOCKS[version];
  const maxBits = dataCwCount * 8;
  push(0, Math.min(4, maxBits - bits.length));
  while (bits.length % 8 !== 0) bits.push(0);

  const dataCws: number[] = [];
  for (let i = 0; i < bits.length; i += 8) {
    let v = 0;
    for (let j = 0; j < 8; j++) v = (v << 1) | bits[i + j];
    dataCws.push(v);
  }
  let padIdx = 0;
  while (dataCws.length < dataCwCount) {
    dataCws.push(padIdx % 2 === 0 ? 0xec : 0x11);
    padIdx++;
  }

  const numBlocks = BLOCKS[version];
  const ecLen = EC_CW[version];
  const blockLen = Math.floor(dataCwCount / numBlocks);
  const dataBlocks: number[][] = [];
  const ecBlocks: number[][] = [];
  let off = 0;
  for (let b = 0; b < numBlocks; b++) {
    const blk = dataCws.slice(off, off + blockLen);
    off += blockLen;
    dataBlocks.push(blk);
    ecBlocks.push(rsRemainder(blk, ecLen));
  }
  const out: number[] = [];
  for (let i = 0; i < blockLen; i++) {
    for (let b = 0; b < numBlocks; b++) out.push(dataBlocks[b][i]);
  }
  for (let i = 0; i < ecLen; i++) {
    for (let b = 0; b < numBlocks; b++) out.push(ecBlocks[b][i]);
  }
  return { version, codewords: out };
}

function buildMatrix(version: number, codewords: number[]): boolean[][] {
  const size = 17 + 4 * version;
  const mod: boolean[][] = Array.from({ length: size }, () => Array(size).fill(false));
  const used: boolean[][] = Array.from({ length: size }, () => Array(size).fill(false));
  const setFn = (x: number, y: number, dark: boolean) => {
    if (x >= 0 && y >= 0 && x < size && y < size) {
      mod[y][x] = dark;
      used[y][x] = true;
    }
  };

  // Finder patterns
  const finder = (cx: number, cy: number) => {
    for (let dy = -4; dy <= 4; dy++) {
      for (let dx = -4; dx <= 4; dx++) {
        const d = Math.max(Math.abs(dx), Math.abs(dy));
        setFn(cx + dx, cy + dy, d !== 2 && d !== 4);
      }
    }
  };
  finder(3, 3);
  finder(size - 4, 3);
  finder(3, size - 4);

  // Timing patterns
  for (let i = 8; i < size - 8; i++) {
    setFn(i, 6, i % 2 === 0);
    setFn(6, i, i % 2 === 0);
  }

  // Alignment patterns
  const pos = ALIGN_POS[version];
  for (const ax of pos) {
    for (const ay of pos) {
      if ((ax === 6 && ay === 6) || (ax === 6 && ay === size - 7) || (ax === size - 7 && ay === 6)) continue;
      for (let dy = -2; dy <= 2; dy++) {
        for (let dx = -2; dx <= 2; dx++) {
          setFn(ax + dx, ay + dy, Math.max(Math.abs(dx), Math.abs(dy)) !== 1);
        }
      }
    }
  }

  // Reserve format info + dark module
  for (let i = 0; i <= 8; i++) {
    if (i !== 6) {
      setFn(8, i, false);
      setFn(i, 8, false);
    }
  }
  for (let i = 0; i < 8; i++) setFn(size - 1 - i, 8, false);
  for (let i = 0; i < 7; i++) setFn(8, size - 1 - i, false);
  setFn(8, size - 8, true);

  // Data placement (mask 0: (x + y) % 2 === 0)
  const bitStream: number[] = [];
  for (const cw of codewords) {
    for (let i = 7; i >= 0; i--) bitStream.push((cw >>> i) & 1);
  }
  let bi = 0;
  let up = true;
  for (let x = size - 1; x >= 1; x -= 2) {
    if (x === 6) x = 5;
    for (let i = 0; i < size; i++) {
      const y = up ? size - 1 - i : i;
      for (let dx = 0; dx < 2; dx++) {
        const cx = x - dx;
        if (!used[y][cx]) {
          const bit = bi < bitStream.length ? bitStream[bi++] : 0;
          const masked = bit ^ ((cx + y) % 2 === 0 ? 1 : 0);
          mod[y][cx] = masked === 1;
        }
      }
    }
    up = !up;
  }

  // Format bits for EC Level L (01) + Mask 0 (000) -> precomputed BCH-masked value 0x77c4
  const fmt = 0x77c4;
  for (let i = 0; i < 15; i++) {
    const bit = ((fmt >>> i) & 1) === 1;
    if (i < 6) setFn(8, i, bit);
    else if (i < 8) setFn(8, i + 1, bit);
    else setFn(8, size - 15 + i, bit);

    if (i < 8) setFn(size - 1 - i, 8, bit);
    else if (i < 9) setFn(15 - i, 8, bit);
    else setFn(14 - i, 8, bit);
  }
  setFn(8, size - 8, true);

  return mod;
}

export function isValidTestnetReceiveAddress(text: string): boolean {
  const s = text.trim();
  return /^ut21[ac-hj-np-z02-9]{60,120}$/.test(s);
}

export function renderQrSvgPath(text: string): { size: number; path: string } | null {
  const clean = text.trim();
  if (!clean) return null;
  const enc = encodeData(clean);
  if (!enc) return null;
  const mat = buildMatrix(enc.version, enc.codewords);
  const size = mat.length;
  const quiet = 4;
  let d = "";
  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) {
      if (mat[y][x]) {
        d += `M${x + quiet},${y + quiet}h1v1h-1z`;
      }
    }
  }
  return { size: size + quiet * 2, path: d };
}

export function renderReceiveAddressQrSvgPath(address: string): { size: number; path: string } | null {
  const clean = address.trim();
  if (!isValidTestnetReceiveAddress(clean)) return null;
  return renderQrSvgPath(clean);
}
