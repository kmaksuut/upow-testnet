// Independent cross-library interop verification for `UPOW-DEVNET-0.8-A`
// Verifies Appendix A (128 MiB Argon2d + SHA3-256), Appendix B (genesis BlockID + synthetic 64 KiB vs 128 MiB),
// OpenSSL 3.5.9 ML-DSA-44 smoke check, AND two-way Rust fips204 -> OpenSSL ML-DSA-44 raw verification!
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

const ROOT = path.resolve(path.dirname(new URL(import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1")), "..");
const vecA = JSON.parse(fs.readFileSync(path.join(ROOT, "vectors", "appendix_a_pow_vector.json"), "utf-8"));
const vecB = JSON.parse(fs.readFileSync(path.join(ROOT, "vectors", "appendix_b_genesis_vector.json"), "utf-8"));
const vecNeg = JSON.parse(fs.readFileSync(path.join(ROOT, "vectors", "negative_pow_and_tx_vectors.json"), "utf-8"));
const vecMlDsa = JSON.parse(fs.readFileSync(path.join(ROOT, "vectors", "cross_lib_mldsa44_vectors.json"), "utf-8"));

function u32le(n) {
  const b = Buffer.alloc(4);
  b.writeUInt32LE(n, 0);
  return b;
}
function frame(buf) {
  return Buffer.concat([u32le(buf.length), buf]);
}
function h256(buf) {
  return crypto.createHash("sha3-256").update(buf).digest();
}
function h384(buf) {
  return crypto.createHash("sha3-384").update(buf).digest();
}

let fails = 0;
function check(label, got, exp) {
  const ok = got === exp;
  console.log(`${ok ? "PASS" : "FAIL"} ${label}`);
  if (!ok) {
    console.log(`  got: ${got}\n  exp: ${exp}`);
    fails++;
  }
}

// 1. ChainID
const chainId = h256(Buffer.from("UPOW-DEVNET-0.8-A", "ascii"));
check("chain_id", chainId.toString("hex"), vecA.chain_id);

// 2. Appendix A full 128 MiB Argon2d via OpenSSL
const hdrA = Buffer.from(vecA.header, "hex");
const parentA = hdrA.subarray(50, 98);
const preA = Buffer.concat([Buffer.from([0x65]), frame(hdrA)]);
const saltA = h256(Buffer.concat([Buffer.from([0x66]), chainId, parentA]));
const mhfA = crypto.argon2Sync("argon2d", {
  message: preA, nonce: saltA, parallelism: 1, tagLength: 32, memory: 131072, passes: 1,
});
const digA = h256(Buffer.concat([Buffer.from([0x67]), frame(hdrA), mhfA]));
const bidA = h384(Buffer.concat([Buffer.from([0x05]), frame(hdrA)]));
const targetA = Buffer.from(vecA.target, "hex");
const acceptA = BigInt("0x" + digA.toString("hex")) <= BigInt("0x" + targetA.toString("hex"));

check("appendix_a.preimage", preA.toString("hex"), vecA.preimage);
check("appendix_a.salt", saltA.toString("hex"), vecA.salt);
check("appendix_a.argon2d_128mib_openssl", mhfA.toString("hex"), vecA.argon2d);
check("appendix_a.pow_digest", digA.toString("hex"), vecA.pow_digest);
check("appendix_a.block_id", bidA.toString("hex"), vecA.block_id);
check("appendix_a.target_accept", acceptA, vecA.target_accept);

// 3. Appendix B Genesis
const hdrB = Buffer.from(vecB.header, "hex");
const emptyTxRoot = h384(Buffer.concat([Buffer.from([0x04, 0x01]), u32le(0)]));
const emptyWitRoot = h384(Buffer.concat([Buffer.from([0x04, 0x02]), u32le(0)]));
const bidB = h384(Buffer.concat([Buffer.from([0x05]), frame(hdrB)]));
check("appendix_b.empty_tx_root", emptyTxRoot.toString("hex"), vecB.empty_tx_root);
check("appendix_b.empty_witness_root", emptyWitRoot.toString("hex"), vecB.empty_witness_root);
check("appendix_b.genesis_id", bidB.toString("hex"), vecB.id);

// 4. Synthetic Appendix B nonce-9 negative fixture (64 KiB accepts, 128 MiB rejects)
const syn = vecNeg.synthetic_pow_nonce9;
const hdrS = Buffer.from(syn.header, "hex");
const parentS = hdrS.subarray(50, 98);
const preS = Buffer.concat([Buffer.from([0x65]), frame(hdrS)]);
const saltS = h256(Buffer.concat([Buffer.from([0x66]), chainId, parentS]));
const mhfFast = crypto.argon2Sync("argon2d", {
  message: preS, nonce: saltS, parallelism: 1, tagLength: 32, memory: 64, passes: 1,
});
const digFast = h256(Buffer.concat([Buffer.from([0x67]), frame(hdrS), mhfFast]));
const mhfFull = crypto.argon2Sync("argon2d", {
  message: preS, nonce: saltS, parallelism: 1, tagLength: 32, memory: 131072, passes: 1,
});
const digFull = h256(Buffer.concat([Buffer.from([0x67]), frame(hdrS), mhfFull]));
const targetS = hdrS.subarray(194, 226);
check("synthetic_nonce9.fast_64kib_digest", digFast.toString("hex"), syn.fast_digest);
check("synthetic_nonce9.fast_64kib_accept", BigInt("0x" + digFast.toString("hex")) <= BigInt("0x" + targetS.toString("hex")), true);
check("synthetic_nonce9.full_128mib_digest", digFull.toString("hex"), syn.full_digest);
check("synthetic_nonce9.full_128mib_reject", BigInt("0x" + digFull.toString("hex")) <= BigInt("0x" + targetS.toString("hex")), false);

// 5. OpenSSL Pure ML-DSA-44 self-check
const { publicKey, privateKey } = crypto.generateKeyPairSync("ml-dsa-44");
const msg = Buffer.from("upow-devnet-0.8-a-pure-mldsa44-interop-check-48b");
const sig = crypto.sign(null, msg, privateKey);
check("openssl.mldsa44_sig_len_2420", sig.length, 2420);
check("openssl.mldsa44_verify_valid", crypto.verify(null, msg, publicKey, sig), true);
check("openssl.mldsa44_verify_tampered", crypto.verify(null, Buffer.from("tampered"), publicKey, sig), false);

// 6. Two-way cross-library check: Rust fips204-generated raw pk/sig verified by OpenSSL!
const spkiPrefix = Buffer.from(vecMlDsa.spki_prefix_hex, "hex");
const rustVec = vecMlDsa.rust_to_openssl;
const rustPkRaw = Buffer.from(rustVec.pk_hex, "hex");
const rustMsg = Buffer.from(rustVec.msg_hex, "hex");
const rustSig = Buffer.from(rustVec.sig_hex, "hex");
const rustPkObj = crypto.createPublicKey({
  key: Buffer.concat([spkiPrefix, rustPkRaw]),
  format: "der",
  type: "spki",
});
const badRustMsg = Buffer.from(rustMsg);
badRustMsg[0] ^= 0x01;
const badRustSig = Buffer.from(rustSig);
badRustSig[5] ^= 0x01;
check("rust_to_openssl.mldsa44_pk_len_1312", rustPkRaw.length, 1312);
check("rust_to_openssl.mldsa44_sig_len_2420", rustSig.length, 2420);
check("rust_to_openssl.mldsa44_verify_valid", crypto.verify(null, rustMsg, rustPkObj, rustSig), true);
check("rust_to_openssl.mldsa44_reject_bad_msg", crypto.verify(null, badRustMsg, rustPkObj, rustSig), false);
check("rust_to_openssl.mldsa44_reject_bad_sig", crypto.verify(null, rustMsg, rustPkObj, badRustSig), false);

console.log(`INTEROP_NODE_OPENSSL=${process.version}/${process.versions.openssl} FAILS=${fails}`);
process.exit(fails === 0 ? 0 : 1);
