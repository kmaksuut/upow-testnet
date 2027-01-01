// Independent ISO 18004 QR decode verification for apps/desktop/src/lib/qr.ts using cached ZXing 3.5.3 (R19).
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { renderReceiveAddressQrSvgPath, renderQrSvgPath } from "../apps/desktop/src/lib/qr.ts";

const here = dirname(fileURLToPath(import.meta.url));
const _repo = resolve(here, "..");

function findZxingJar() {
  if (process.env.ZXING_CORE_JAR && existsSync(process.env.ZXING_CORE_JAR)) {
    return process.env.ZXING_CORE_JAR;
  }
  const base = join(homedir(), ".gradle/caches/modules-2/files-2.1/com.google.zxing/core/3.5.3");
  if (!existsSync(base)) return null;
  for (const sub of readdirSync(base)) {
    const cand = join(base, sub, "core-3.5.3.jar");
    if (existsSync(cand)) return cand;
  }
  return null;
}

function rasterizeSvgPath(qr, scale = 4) {
  const dim = qr.size;
  const grid = Array.from({ length: dim }, () => Array(dim).fill(0));
  const re = /M(\d+),(\d+)h1v1h-1z/g;
  let m;
  while ((m = re.exec(qr.path)) !== null) {
    const x = Number(m[1]);
    const y = Number(m[2]);
    assert.ok(x >= 4 && x < dim - 4, `quiet zone violated at x=${x}, dim=${dim}`);
    assert.ok(y >= 4 && y < dim - 4, `quiet zone violated at y=${y}, dim=${dim}`);
    grid[y][x] = 1;
  }
  // Build ASCII 0/1 matrix scaled up for ZXing BinaryBitmap
  const outDim = dim * scale;
  const lines = [`${outDim} ${outDim}`];
  for (let y = 0; y < outDim; y++) {
    const row = grid[Math.floor(y / scale)];
    let s = "";
    for (let x = 0; x < outDim; x++) s += row[Math.floor(x / scale)] ? "1" : "0";
    lines.push(s);
  }
  return lines.join("\n");
}

const TEST_ADDRESSES = [
  "ut21qpzry9x8gf2tvdw0s3jn54khce6mua7lqpzry9x8gf2tvdw0s3jn54khce6mua7lqpzry9x8gf2tvdw0s3jn54",
  "ut21qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq2x",
  "ut2199999999999999999999999999999999999999999999999999999999999999999999999999999999999az",
];

// Negative validation checks
assert.equal(renderReceiveAddressQrSvgPath(""), null, "empty address must fail");
assert.equal(renderReceiveAddressQrSvgPath("utn1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq"), null, "retired utn1 prefix must fail");
assert.equal(renderReceiveAddressQrSvgPath("https://example.com"), null, "URL must fail");
assert.equal(renderReceiveAddressQrSvgPath("ut21short"), null, "shortened address must fail");

// Positive encoding + quiet zone check
const encoded = TEST_ADDRESSES.map((addr) => {
  const qr = renderReceiveAddressQrSvgPath(addr);
  assert.ok(qr !== null, `failed to encode ${addr}`);
  return { addr, qr, matrix: rasterizeSvgPath(qr, 4) };
});

// Check arbitrary generic helper still works
assert.ok(renderQrSvgPath("hello-upow") !== null);

const jar = findZxingJar();
if (!jar) {
  console.log("ZXING_NOT_FOUND: validated encoding & quiet zone=4 only (independent decode SKIPPED)");
  process.exit(0);
}

const workDir = mkdtempSync(join(tmpdir(), "upow-qr-test-"));
try {
  mkdirSync(workDir, { recursive: true });
  const javaSrc = `
import com.google.zxing.*;
import com.google.zxing.common.*;
import com.google.zxing.qrcode.QRCodeReader;
import java.nio.file.*;
import java.util.*;

public class QrVerify {
  public static void main(String[] args) throws Exception {
    QRCodeReader reader = new QRCodeReader();
    for (String p : args) {
      List<String> lines = Files.readAllLines(Path.of(p));
      String[] dims = lines.get(0).split(" ");
      int w = Integer.parseInt(dims[0]);
      int h = Integer.parseInt(dims[1]);
      BitMatrix bm = new BitMatrix(w, h);
      for (int y = 0; y < h; y++) {
        String row = lines.get(y + 1);
        for (int x = 0; x < w; x++) {
          if (row.charAt(x) == '1') bm.set(x, y);
        }
      }
      BinaryBitmap bmp = new BinaryBitmap(new HybridBinarizer(new BitMatrixLuminanceSource(bm)));
      Result res = reader.decode(bmp);
      System.out.println(res.getText());
    }
  }
  static class BitMatrixLuminanceSource extends LuminanceSource {
    private final BitMatrix bm;
    BitMatrixLuminanceSource(BitMatrix bm) { super(bm.getWidth(), bm.getHeight()); this.bm = bm; }
    @Override public byte[] getRow(int y, byte[] row) {
      int w = getWidth();
      if (row == null || row.length < w) row = new byte[w];
      for (int x = 0; x < w; x++) row[x] = bm.get(x, y) ? (byte) 0 : (byte) 255;
      return row;
    }
    @Override public byte[] getMatrix() {
      int w = getWidth(), h = getHeight();
      byte[] out = new byte[w * h];
      for (int y = 0; y < h; y++) for (int x = 0; x < w; x++) out[y * w + x] = bm.get(x, y) ? (byte) 0 : (byte) 255;
      return out;
    }
  }
}
`;
  const javaFile = join(workDir, "QrVerify.java");
  writeFileSync(javaFile, javaSrc, "utf8");
  const matFiles = encoded.map((e, i) => {
    const f = join(workDir, `mat_${i}.txt`);
    writeFileSync(f, e.matrix, "utf8");
    return f;
  });
  execFileSync("javac", ["-cp", jar, javaFile], { stdio: "inherit" });
  const cpSep = process.platform === "win32" ? ";" : ":";
  const stdout = execFileSync("java", ["-cp", `${workDir}${cpSep}${jar}`, "QrVerify", ...matFiles], {
    encoding: "utf8",
  });
  const decoded = stdout.trim().split(/\r?\n/);
  assert.equal(decoded.length, TEST_ADDRESSES.length);
  for (let i = 0; i < TEST_ADDRESSES.length; i++) {
    assert.equal(decoded[i], TEST_ADDRESSES[i], `ZXing decoded mismatch at ${i}`);
  }
  console.log(`DESKTOP_QR_ZXING_VERIFY_OK (${TEST_ADDRESSES.length}/${TEST_ADDRESSES.length} decoded byte-for-byte, quiet_zone=4)`);
} finally {
  rmSync(workDir, { recursive: true, force: true });
}
