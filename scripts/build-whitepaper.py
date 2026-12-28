"""Generate the English protocol paper. Run with Python and ReportLab."""
from pathlib import Path
from reportlab.pdfgen import canvas
from reportlab.lib.colors import HexColor
from reportlab.lib.utils import simpleSplit

out = Path(__file__).resolve().parents[1] / "apps/explorer/whitepaper.pdf"
doc = canvas.Canvas(str(out), pagesize=(595,842), invariant=1)
doc.setTitle("Universal Proof of Work | Protocol and verification")
doc.setAuthor("U-PoW")
ink, purple, slate = "#14182F", "#5542BA", "#424B66"

def line(x, y, text, size=11, font="Helvetica", color=ink):
    assert doc.stringWidth(text, font, size) <= 595-x-36, text
    doc.setFillColor(HexColor(color))
    doc.setFont(font, size)
    doc.drawString(x, y, text)

def page(n, section, title, deck, parts):
    doc.setFillColor(HexColor("#F7F8FD"))
    doc.rect(0,0,595,842,stroke=0,fill=1)
    line(47,790,"U-POW    /    UNIVERSAL PROOF OF WORK",10,"Helvetica-Bold",purple)
    line(442,790,section,9,"Helvetica-Bold",purple)
    line(47,724,title,29,"Helvetica-Bold")
    y=686
    for t in simpleSplit(deck,"Helvetica",14,488):
        line(47,y,t,14,"Helvetica",slate)
        y-=20
    y-=25
    for heading, body, formula in parts:
        line(47,y,heading,15,"Helvetica-Bold",purple)
        y-=24
        for t in simpleSplit(body,"Helvetica",11.6,488):
            line(47,y,t,11.6)
            y-=16.5
        if formula:
            y-=5
            doc.setFillColor(HexColor("#E9E7FF"))
            doc.roundRect(47,y-10,501,31,6,stroke=0,fill=1)
            line(59,y,formula,10.5,"Courier-Bold",purple)
            y-=24
        y-=23
    assert y>28,(n,y)
    doc.setStrokeColor(HexColor("#CCCEE4"))
    doc.line(47,61,548,61)
    line(47,39,"U-POW    /    DEVELOPMENT AND TESTNET     04",9,"Helvetica-Bold",slate)
    line(503,39,f"0{n} / 09",9,"Helvetica-Bold",slate)
    doc.showPage()

page(1,"OVERVIEW","Universal Proof of Work",
"A CPU-oriented ledger with independent verification, local signing and solo mining. Sections 1-7 describe the pilot. Section 8 specifies the separate public L1 testnet candidate.",[
("Abstract","A participant can hold keys without maintaining a ledger, search for proof of work without controlling a wallet, or verify blocks without mining. The design separates these tasks so that each device can take on a role suited to its memory, storage and energy budget.",""),
("From payment to confirmation","The wallet selects spendable outputs, signs the transaction locally and broadcasts it. Nodes apply admission policy. A miner commits a transaction set to a candidate header. Each full node checks the resulting block before extending its active ledger. Inclusion gives one confirmation. Later blocks increase depth while the block remains on that branch.","depth = active height - inclusion height + 1"),
("Participation","Genesis pays no subsidy. There is no stake deposit for verification. Solo miners direct the block payment to a reward address. A device earns no periodic payment simply by holding a copy of the history. Independent validation enforces the rules, while accumulated work orders valid branches.",""),
("Reading guide","Sections 2 and 3 define work and value. Sections 4 and 5 describe validation, retention and wallet trust. Sections 6 and 7 map the proofs and experimental contracts. Section 8 describes the next monetary design.","")])

page(2,"WORK","The header search",
"A miner varies a nonce in a canonical 234-byte header. A verifier recomputes the same memory-hard function and compares its digest to the required target.",[
("01    Encoding and salt","Let H be the encoded header and F(H) its length-prefixed frame with a four-byte little-endian length. Let C be the chain identifier, P the parent identifier and || concatenation. H256 denotes SHA3-256. Hexadecimal tags separate the three input domains.","X = 0x65 || F(H)         S = H256(0x66 || C || P)"),
("02    Memory-hard evaluation","The profile uses Argon2d version 0x13 with one pass, one lane, 131,072 KiB of memory and a 32-byte output M. The 128 MiB workspace is for one evaluation. The application, operating system and database require additional memory.","M = Argon2d(X, S)      D = H256(0x67 || F(H) || M)"),
("03    Acceptance","Interpret D as an unsigned big-endian integer. The target T must match the value derived from the parent. Under a uniform digest model, each attempt succeeds with probability p. This is an expectation, with no guaranteed waiting time.","D <= T       p = (T + 1) / 2^256       E[attempts] = 1 / p"),
("04    Difficulty","The spacing objective is 120 seconds. ASERT uses a 172,800-second half-life. For parent height h, delta is elapsed time from genesis less 120h seconds. This expression gives intuition. Integer arithmetic, the initial block rule and clamping in difficulty.rs determine the actual target.","T(next) ~ min(2^252 - 1, (2^252 - 1) * 2^(delta / 172800))")])

page(3,"ACCOUNTING","Value and issuance",
"Amounts are integers. One UPOW contains 100,000,000 atomic units. The display name uni refers to one such unit and has no effect on serialization.",[
("Spend authorization","An input identifies a prior transaction and output index. Each spent output must exist, be mature and be authorized. ML-DSA-44 authenticates spending under the profile rules. A transaction cannot spend an output twice. Change is an ordinary output.","sum(inputs) = sum(outputs) + fee + burn"),
("Current devnet issuance","At height h greater than zero, era e is floor((h - 1) / 1,050,000). Genesis issues zero. The initial subsidy is 10 UPOW. Rounding down in atomic units makes the exact maximum cumulative issuance 20,999,999.86350000 UPOW, below the nominal 21 million ceiling.","B(h) = floor(1,000,000,000 / 2^e)   [atomic units]"),
("Miner payment","The block reward transaction collects the scheduled subsidy and included transaction fees. Coinbase outputs mature at a height difference of 100. Burned units are removed. Fees transfer existing value and do not increase issuance.","reward = B(h) + sum(fees)     supply change = B(h) - sum(burns)"),
("Example","A 12 UPOW input funds 9 UPOW to a recipient and 2.98 UPOW back to the sender. With a 0.01 fee and a 0.01 burn, the input balances exactly. In the first era a block containing only this transfer pays 10.01 UPOW and increases net supply by 9.99 UPOW.","")])

page(4,"VALIDATION","Choosing and retaining history",
"Validation checks the rules that created the current state. Retention determines which past bytes a node can serve to another participant.",[
("Chain selection","For each valid block compute integer work from its target. Nodes compare cumulative work over valid branches. A higher block count alone does not establish a stronger branch. A reorganization removes the old suffix and applies a competing valid suffix.","work(T) = floor(2^256 / (T + 1))    W(chain) = sum(work)"),
("The transition","The header commits to the parent, transactions and witnesses. A node checks the header and body, resolves inputs and verifies authorizations. It updates the unspent set and accounting totals. Undo data records information needed to reverse a transition under its preconditions.","U(next) = (U(previous) minus spent outputs) union created outputs"),
("Capacity","The encoded block limit is 8 MiB including the header. A block allows at most 2,048 normal transactions, 4,096 inputs, 3,000 outputs and 2,048 signature checks in the V2 implementation. The byte limit can bind first. At target spacing, 262,800 blocks fit a 365-day year in expectation.","262,800 * 8,388,608 B = 2,204,526,182,400 B per nominal year"),
("Pruning","A standard node verifies historical blocks before releasing older bodies. The current 512-block retention window spans about 17 hours at target spacing. Headers, live outputs and indexes also consume storage. Deep recovery and new synchronization depend on reachable sources of older data. Archive nodes retain that history.","")])

page(5,"CLIENTS","Wallets, miners and peers",
"Keys authorize spending. Work providers propose templates. Full nodes independently decide whether a block belongs on their valid chain.",[
("Local custody","The wallet keeps signing material on the device. Its encrypted keystore uses Argon2id and AES-256-GCM. A remote balance is a report about one address at one chain tip. Check network identity, account and freshness before displaying it. A failed query conveys no information about the balance.",""),
("Remote solo mining","A worker presents a payout address and receives a time-limited job with a header and nonce range. It evaluates the header locally and submits the job identifier and candidate nonce. The provider verifies the candidate. No pooled shares or periodic payouts are involved. The worker relies on its provider for transaction selection, payout construction and publication.",""),
("Admission and fees","The reference mempool admits spends of confirmed outputs. Its selection policy compares fee per serialized byte using integer cross-products, with a transaction identifier tie-break. On the pilot, a zero-fee transaction may be included when policy and space permit. Local policy can vary.","prefer A over B by rate when fee(A) * bytes(B) > fee(B) * bytes(A)"),
("Trust and availability","A malicious peer can withhold blocks or present a stale view. Additional independent peers reduce exposure to a single source. More node identities do not create additional work. Remote wallets disclose queried addresses to the provider and depend on it for a complete history. Solo mining depends on access to current work.","")])

page(6,"FORMAL MODEL","What the proofs establish",
"Lean statements quantify over mathematical models and explicit hypotheses. The implementation boundary matters when applying a theorem to running software.",[
("Accounting and issuance","UPOW.Accounting contains applyValueBlock_supply_equation and cumulative_supply_upper_bound. They relate block application to the accounting model. UPOW.CandidateMonetary contains candidate_total_minted_eq and candidate_all_heights_minted_le for the discrete subsidy schedule.",""),
("Transition inversion","UPOW.Devnet08.BlockTransitionUndo proves applyUndo_after_applyDelta for the pure state model under its stated consistency hypotheses. The guarantee concerns the modeled state transformation. Crash recovery also depends on storage transactions and durable writes.","undo(apply(state, delta), undo data) = state   [under hypotheses]"),
("Work and refinement","UPOW.Pow.SpecRefinement proves verifyHeaderPoWBool_eq_true_iff for the modeled verifier and its memory-hard interface. This connects a Boolean check to a logical predicate. Concrete Argon2d behavior, library security, Rust memory handling and network availability remain separate implementation assumptions.",""),
("Implementation references","The executable specification is distributed across upow-primitives (constants, codec, types), upow-pow (header evaluation) and upow-consensus (difficulty, monetary, transition). Phase 8.7 differential cases compare selected Lean and Rust values. Agreement on a finite corpus does not prove equivalence for all inputs. Cryptographic references include FIPS 202, FIPS 204 and RFC 9106.","")])
page(7,"RESEARCH","Conditional payments",
"The development branch extends normal transactions with version 2 witnesses. Deployment requires coordinated activation across all validators.",[
("Authorization and time","A multisignature policy commits to an ordered set of up to 16 owners and a threshold. Each selected member supplies a separate ML-DSA-44 signature. Absolute locks refer to a block height. Relative locks use the height at which the spent output was created.","absolute: h >= H      relative: h >= created_height + delay"),
("Conditional exchange","A hash-locked payment can be claimed with a matching preimage and recipient authorization. The refund branch requires its time condition and refund authorization. SHA-256 and SHA3-256 are supported. A complete cross-chain swap also needs coordination, confirmations and independent chain monitoring.",""),
("Payment channels","The reference simulation uses two-party funding, signed commitments and a delayed local output. A counterparty with the revocation material can contest an obsolete state. The prototype holds both signing keys in one process. Production use requires independent signers, durable state, dispute monitoring and a transport protocol.",""),
("Proof scope","UPOW.Devnet08.ContractsV2 models branch tags, signer ordering, lock monotonicity and a dispute interval. The penalty branch is admissible while the delayed branch is unavailable in that interval. This statement alone cannot guarantee timely inclusion, routing, payment delivery or network interoperability.","")])

page(8,"TESTNET 1","Ongoing mining incentives",
"UPOW-TESTNET-1 uses its own genesis, UPT1 wire prefix and utn1 addresses. The pilot retains the schedule in section 3.",[
("Issuance rule","Genesis pays zero. Each era lasts 525,960 blocks. Starting at height one, the first four eras pay 1,000, 500, 250 and 125 UPOW per block. From height 2,103,841 onward every block pays 100 UPOW. Calculations use 100,000,000 uni per UPOW.","R(h) = max(100, 1000 / 2^e) UPOW     e = floor((h - 1) / 525960)"),
("Long-run supply","The first four eras issue 986,175,000 UPOW. At the target interval this takes eight years of 365.25 days. The permanent reward adds 26,298,000 UPOW per target year. Actual dates depend on observed block spacing.","G(h) = 986175000 + 100 * (h - 2103840) UPOW    for h >= 2103840"),
("Transaction costs","Every non-coinbase transaction pays the miner at least one uni for each started 4 KiB, including witness and framing. Priority payments go to the miner. Burning is optional and cannot satisfy this minimum. Only burns offset issuance.","minimum fee = ceil(framed bytes / 4096) uni"),
("Scope","UPOW.Next models the permanent tail and exact fee rounding. Gross issuance calculations use 128 bits. Persistent signed 64-bit counters require an eventual upgrade. Testnet rejects experimental revocation witnesses. HTLC conditions alone do not provide cross-chain settlement.","")])

page(9,"PAYMENT LAB","Conditional settlement",
"The offline lab exercises real signatures on synthetic outputs. It never contacts a wallet, broadcasts a transaction or connects to another chain.",[
("Two paths","A sender reaches a recipient via two distinct relays. The first path takes its bottleneck capacity or the requested amount, whichever is smaller. The second covers the remainder. Excess demand fails before any channel update.","x = min(amount, cap_AB, cap_BD)     y = amount - x"),
("Conservation","Each local channel updates both balances by the same amount in opposite directions. UPOW.Next.relay_conservation proves a three-party balance identity assuming adequate liquidity. The demo uses zero routing fees. Atomic settlement across independent relays needs conditional forwarding and coordinated failure recovery.",""),
("Dispute handling","A local appointment associates an obsolete commitment ID with a signed sweep. The lab verifies the ID and response interval, validates the sweep and rejects a repeated spend. A real service needs durable enrollment, block monitoring, reorg recovery and timely rebroadcast.","confirmed height < next height < confirmed height + delay"),
("Interoperability","The two hash-locked outputs share a digest and have staggered deadlines. Their claim and refund conditions are checked on a single synthetic ledger. An external chain adapter must independently observe finality. The channel model makes no claim of Bitcoin Lightning interoperability.","")])
doc.save()
