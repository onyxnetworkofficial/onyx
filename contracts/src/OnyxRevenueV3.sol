// SPDX-License-Identifier: Apache-2.0
pragma solidity 0.8.30;

import {OnyxCommit} from "./OnyxCommit.sol";
import {OnyxLedger} from "./OnyxLedger.sol";
import {IOnyxLedgerView, IRevenueToken} from "./OnyxRevenue.sol";

/// @notice Where a label set's share goes (ADR-0069 draft 4 section 4): fixed in the registry
/// when the set is registered, never named by the reporter. Zero: the share goes to the treasury.
interface ILabelPayees {
    function labelPayeeOf(bytes32 labelSetHash) external view returns (address);
}

/// @notice The receiving address of one shard, or of one announced list of shards (ADR-0069
/// draft 4 section 1). Every forwarder is an EIP-1167 clone of one implementation that
/// `OnyxRevenueV3` deploys in its constructor; a clone reads the implementation's immutables, so
/// it needs no storage, no initializer and no owner. Only `revenue` may make it move anything.
contract OnyxShardForwarder {
    address public immutable revenue;
    IRevenueToken public immutable token;
    address public immutable treasury;

    error NotRevenue();
    error TransferFailed();

    constructor(IRevenueToken token_, address treasury_) {
        revenue = msg.sender;
        token = token_;
        treasury = treasury_;
    }

    /// @notice The revenue token: its balance minus one unit to `revenue` (the unit keeps the
    /// next payment off a zero-to-nonzero balance store and is never counted). Any other asset:
    /// its whole balance straight to the treasury, the asset's answer read only as success.
    function pull(address asset) external {
        if (msg.sender != revenue) revert NotRevenue();
        if (asset == address(token)) {
            uint256 bal = token.balanceOf(address(this));
            if (bal > 1 && !token.transfer(revenue, bal - 1)) revert TransferFailed();
            return;
        }
        (bool ok, bytes memory b) =
            asset.call(abi.encodeWithSignature("balanceOf(address)", address(this)));
        if (!ok || b.length < 32) return;
        uint256 all = abi.decode(b, (uint256));
        if (all == 0) return;
        (ok,) = asset.call(abi.encodeWithSignature("transfer(address,uint256)", treasury, all));
        if (!ok) revert TransferFailed();
    }
}

/// @title OnyxRevenueV3
/// @notice Shard revenue where the payment itself names the shard it pays for (ROADMAP H4,
/// THREATS REV-1, ADR-0069 draft 4). Each shard, and each announced list of shards, has its own
/// receiving address (a CREATE2 clone made here); a payment lands there by any x402 client or
/// facilitator; the open sweeps move it in and credit exactly what arrived. No path credits a
/// shard from value this contract already holds: there is no `credit` and no reporter `settle`,
/// and value sent here directly goes to the treasury (`sweepUnallocated`). Label payees come
/// from the registry, never from the reporter. Recipients, split and claims are those of
/// `OnyxRevenue` (ADR-0026, R-REV-1, R-REV-2).
contract OnyxRevenueV3 {
    uint16 public constant BPS = 10_000;
    uint8 internal constant MINER = 1;
    uint8 internal constant VALIDATOR = 2;
    /// The round of every level-2 observation book (R-REV-12): its books pay only the treasury.
    uint64 public constant OBSERVATION_ROUND = type(uint64).max;
    /// Largest announced list (the metric read's candidates, ADR-0069 section 3).
    uint256 public constant MAX_LIST = 16;
    /// Largest `sweepMany` batch.
    uint256 public constant MAX_SWEEP = 64;
    bytes32 public constant LIST_TAG = keccak256("onyx-shard-list-v1");

    struct Book {
        bool registered;
        uint32 miners;
        uint32 validators;
        uint64 finalizedAt;
        bytes32 labelSet;
        uint128 perMiner;
        uint128 perValidator;
        uint128 revenue;
    }

    struct Pair {
        uint64 round;
        bytes32 shard;
    }

    /// An EIP-3009 authorization whose `to` is a forwarder.
    struct Authorization {
        address from;
        uint256 value;
        uint256 validAfter;
        uint256 validBefore;
        bytes32 nonce;
    }

    IRevenueToken public immutable token;
    IOnyxLedgerView public immutable ledger;
    ILabelPayees public immutable payees;
    address public immutable owner;
    address public immutable treasury;
    /// The forwarder implementation every clone copies (made in the constructor).
    address public immutable forwarderImpl;
    uint16 public immutable minersBps;
    uint16 public immutable validatorsBps;
    uint16 public immutable labelsBps;
    uint16 public immutable treasuryBps;
    /// Opens observation books only (`registerObservation`); names no shard and no payee.
    address public reporter;

    mapping(uint64 => mapping(bytes32 => Book)) public books;
    mapping(uint64 => mapping(bytes32 => mapping(address => uint8))) public roleOf;
    mapping(uint64 => mapping(bytes32 => mapping(address => uint128))) public claimedMiner;
    mapping(uint64 => mapping(bytes32 => mapping(address => uint128))) public claimedValidator;
    mapping(address => uint64) public lastAccepted;
    mapping(address => uint256) public balanceOf;
    /// List forwarders announced on chain (anyone can rebuild every list from `ListAnnounced`).
    mapping(address => bool) public announced;
    uint256 public allocated;
    uint256 public paidOut;
    bool private _locked;

    event ObservationRegistered(bytes32 indexed fact);
    event ShardRegistered(
        uint64 indexed round,
        bytes32 indexed shard,
        uint32 miners,
        uint32 validators,
        bytes32 labelSet
    );
    event Credited(
        uint64 indexed round,
        bytes32 indexed shard,
        uint128 amount,
        address indexed payer,
        bytes32 nonce
    );
    event Swept(
        uint64 indexed round, bytes32 indexed shard, address indexed forwarder, uint256 got
    );
    event ListAnnounced(address indexed forwarder, Pair[] list);
    event ListSwept(address indexed forwarder, uint256 got, uint256 perShard, uint256 remainder);
    event UnallocatedSwept(uint256 amount);
    event Rescued(address indexed forwarder, address indexed asset);
    event Claimed(uint64 indexed round, bytes32 indexed shard, address indexed who, uint256 amount);
    event Withdrawn(address indexed who, uint256 amount);
    event ReporterSet(address reporter);

    error BadSplit();
    error NotReporter();
    error NotOwner();
    error AlreadyRegistered();
    error NotRegistered();
    error NotFinal();
    error BadFields();
    error BadList();
    error NotAnnounced();
    error TooMany();
    error TransferFailed();
    error Reentrancy();
    error NotReceived();
    error CloneFailed();
    error IsRevenueToken();

    modifier nonReentrant() {
        if (_locked) revert Reentrancy();
        _locked = true;
        _;
        _locked = false;
    }

    /// @param bps miners, validators, labels, treasury shares in basis points; sum 10,000.
    constructor(
        IRevenueToken token_,
        IOnyxLedgerView ledger_,
        ILabelPayees payees_,
        address reporter_,
        address treasury_,
        uint16[4] memory bps
    ) {
        if (
            uint256(bps[0]) + bps[1] + bps[2] + bps[3] != BPS || treasury_ == address(0)
                || reporter_ == address(0) || address(payees_).code.length == 0
        ) revert BadSplit();
        token = token_;
        ledger = ledger_;
        payees = payees_;
        owner = treasury_;
        treasury = treasury_;
        reporter = reporter_;
        minersBps = bps[0];
        validatorsBps = bps[1];
        labelsBps = bps[2];
        treasuryBps = bps[3];
        forwarderImpl = address(new OnyxShardForwarder(token_, treasury_));
    }

    // ------------------------------------------------------------------ addresses

    /// @notice The receiving address of shard `shard` of round `round` (no code until its first
    /// sweep; a token balance needs none).
    function forwarderOf(uint64 round, bytes32 shard) public view returns (address) {
        return _predict(_shardSalt(round, shard));
    }

    /// @notice The receiving address of an announced list (1 to 16 pairs, strictly increasing).
    function listForwarderOf(Pair[] calldata list) public view returns (address) {
        return _predict(_listSalt(list));
    }

    function _shardSalt(uint64 round, bytes32 shard) internal pure returns (bytes32) {
        return keccak256(abi.encode(round, shard));
    }

    function _listSalt(Pair[] calldata list) internal pure returns (bytes32) {
        return keccak256(abi.encode(LIST_TAG, list));
    }

    /// The EIP-1167 init code of a clone of `forwarderImpl` (55 bytes).
    function _cloneCode() internal view returns (bytes memory) {
        return abi.encodePacked(
            hex"3d602d80600a3d3981f3363d3d373d3d3d363d73",
            forwarderImpl,
            hex"5af43d82803e903d91602b57fd5bf3"
        );
    }

    function _predict(bytes32 salt) internal view returns (address) {
        return address(
            uint160(
                uint256(
                    keccak256(
                        abi.encodePacked(bytes1(0xff), address(this), salt, keccak256(_cloneCode()))
                    )
                )
            )
        );
    }

    /// The clone at `salt`, created when it has no code yet (checked against the prediction).
    function _forwarder(bytes32 salt) internal returns (OnyxShardForwarder f) {
        address at = _predict(salt);
        if (at.code.length == 0) {
            bytes memory code = _cloneCode();
            address made;
            assembly ("memory-safe") {
                made := create2(0, add(code, 32), mload(code), salt)
            }
            if (made != at) revert CloneFailed();
        }
        return OnyxShardForwarder(at);
    }

    // ------------------------------------------------------------------ inflows

    /// Pull a forwarder's revenue token in and return exactly what arrived.
    function _pull(OnyxShardForwarder f) internal returns (uint256 got) {
        uint256 before = token.balanceOf(address(this));
        f.pull(address(token));
        got = token.balanceOf(address(this)) - before;
        if (got > type(uint128).max) revert BadFields();
    }

    /// @notice Move a shard's forwarder balance in and credit exactly what arrived. Open to
    /// anyone; who calls it, or when, changes nothing (the payee is fixed in the registry).
    function sweep(uint64 round, bytes32 shard) public nonReentrant returns (uint256 got) {
        if (!books[round][shard].registered) revert NotRegistered();
        got = _sweep(round, shard);
    }

    function _sweep(uint64 round, bytes32 shard) internal returns (uint256 got) {
        OnyxShardForwarder f = _forwarder(_shardSalt(round, shard));
        got = _pull(f);
        if (got != 0) _credit(round, shard, uint128(got));
        emit Swept(round, shard, address(f), got);
    }

    /// @notice `sweep` for up to `MAX_SWEEP` shards; an unregistered one is skipped without
    /// pulling, and each forwarder is measured on its own.
    function sweepMany(Pair[] calldata pairs) external nonReentrant returns (uint256 total) {
        if (pairs.length > MAX_SWEEP) revert TooMany();
        for (uint256 i = 0; i < pairs.length; i++) {
            if (!books[pairs[i].round][pairs[i].shard].registered) continue;
            total += _sweep(pairs[i].round, pairs[i].shard);
        }
    }

    /// @notice Submit an x402 authorization to the token with `to` = this shard's forwarder and
    /// sweep it, in one call. Open to anyone: the payer's signature fixes `to`, so no caller can
    /// choose another shard. Reverts on an unregistered book (the authorization stays usable).
    function settleTo(uint64 round, bytes32 shard, Authorization calldata a, bytes calldata sig)
        external
        nonReentrant
        returns (uint256 got)
    {
        if (!books[round][shard].registered) revert NotRegistered();
        address to = forwarderOf(round, shard);
        uint256 before = token.balanceOf(to);
        token.transferWithAuthorization(
            a.from, to, a.value, a.validAfter, a.validBefore, a.nonce, sig
        );
        if (token.balanceOf(to) - before != a.value) revert NotReceived();
        got = _sweep(round, shard);
        emit Credited(round, shard, uint128(got), a.from, a.nonce);
    }

    /// The list's checks: 1 to `MAX_LIST` pairs, strictly increasing by (round, shard).
    function _checkList(Pair[] calldata list) internal pure {
        if (list.length == 0 || list.length > MAX_LIST) revert BadList();
        for (uint256 i = 1; i < list.length; i++) {
            Pair calldata p = list[i - 1];
            Pair calldata q = list[i];
            if (p.round > q.round || (p.round == q.round && uint256(p.shard) >= uint256(q.shard))) {
                revert BadList();
            }
        }
    }

    /// @notice Announce a list on chain, so anyone can find and sweep its forwarder. Open to
    /// anyone; a list is announced once.
    function announceList(Pair[] calldata list) external returns (address forwarder) {
        _checkList(list);
        forwarder = listForwarderOf(list);
        if (!announced[forwarder]) {
            announced[forwarder] = true;
            emit ListAnnounced(forwarder, list);
        }
    }

    /// @notice Move an announced list's forwarder balance in and split what arrived equally over
    /// its members, the remainder to the treasury, in one call. Reverts unless every member is
    /// registered (the money waits in the forwarder: every member is final, so anyone can
    /// register the rest). Nothing a list receives is left unallocated.
    function sweepList(Pair[] calldata list) public nonReentrant returns (uint256 got) {
        got = _sweepList(list);
    }

    function _sweepList(Pair[] calldata list) internal returns (uint256 got) {
        _checkList(list);
        bytes32 salt = _listSalt(list);
        if (!announced[_predict(salt)]) revert NotAnnounced();
        for (uint256 i = 0; i < list.length; i++) {
            if (!books[list[i].round][list[i].shard].registered) revert NotRegistered();
        }
        OnyxShardForwarder f = _forwarder(salt);
        got = _pull(f);
        uint256 share = got / list.length;
        if (share != 0) {
            for (uint256 i = 0; i < list.length; i++) {
                _credit(list[i].round, list[i].shard, uint128(share));
            }
        }
        uint256 rem = got - share * list.length;
        if (rem != 0) {
            balanceOf[treasury] += rem;
            allocated += rem;
        }
        emit ListSwept(address(f), got, share, rem);
    }

    /// @notice `settleTo` for an announced list.
    function settleToList(Pair[] calldata list, Authorization calldata a, bytes calldata sig)
        external
        nonReentrant
        returns (uint256 got)
    {
        _checkList(list);
        address to = listForwarderOf(list);
        uint256 before = token.balanceOf(to);
        token.transferWithAuthorization(
            a.from, to, a.value, a.validAfter, a.validBefore, a.nonce, sig
        );
        if (token.balanceOf(to) - before != a.value) revert NotReceived();
        got = _sweepList(list);
    }

    /// @notice Pay a shard directly (no x402): the measured amount is credited.
    function pay(uint64 round, bytes32 shard, uint128 amount) external nonReentrant {
        if (!books[round][shard].registered) revert NotRegistered();
        uint256 before = token.balanceOf(address(this));
        if (!token.transferFrom(msg.sender, address(this), amount)) revert TransferFailed();
        uint256 got = token.balanceOf(address(this)) - before;
        _credit(round, shard, uint128(got));
        emit Credited(round, shard, uint128(got), msg.sender, bytes32(0));
    }

    /// @notice Value that reached this contract itself (a payment signed to it, a plain
    /// transfer) goes to the treasury. Safe because every inflow above is credited inside the
    /// same locked call: nobody can move a shard's money in uncredited.
    function sweepUnallocated() external nonReentrant returns (uint256 amount) {
        amount = unallocated();
        if (amount != 0) {
            balanceOf[treasury] += amount;
            allocated += amount;
            emit UnallocatedSwept(amount);
        }
    }

    /// @notice Any asset other than the revenue token that sits in a shard's forwarder goes to
    /// the treasury. Plain ETH stays where it is (a forwarder takes none once it has code).
    function rescue(uint64 round, bytes32 shard, address asset) external nonReentrant {
        _rescue(_shardSalt(round, shard), asset);
    }

    /// @notice `rescue` for a list's forwarder.
    function rescueList(Pair[] calldata list, address asset) external nonReentrant {
        _checkList(list);
        _rescue(_listSalt(list), asset);
    }

    function _rescue(bytes32 salt, address asset) internal {
        if (asset == address(token)) revert IsRevenueToken();
        OnyxShardForwarder f = _forwarder(salt);
        f.pull(asset);
        emit Rescued(address(f), asset);
    }

    // ------------------------------------------------------------------ books

    /// @notice Replace the reporter (owner only); it only opens observation books.
    function setReporter(address reporter_) external {
        if (msg.sender != owner) revert NotOwner();
        if (reporter_ == address(0)) revert BadSplit();
        reporter = reporter_;
        emit ReporterSet(reporter_);
    }

    /// @notice Fix a final shard's recipients, as `OnyxRevenue.register` (R-REV-1, L9S-1).
    function register(uint64 id, bytes32 shard, OnyxCommit.CommitmentFields calldata f)
        external
        nonReentrant
    {
        if (id == OBSERVATION_ROUND) revert BadFields();
        Book storage b = books[id][shard];
        if (b.registered) revert AlreadyRegistered();
        if (!ledger.isFinal(id, shard)) revert NotFinal();
        (, bool closed, uint64 finalizedAt, bytes32 finalRoot, bytes32 finalBinding) =
            ledger.shardState(id, shard);
        if (f.root != finalRoot || OnyxCommit.bindingHash(f) != finalBinding) revert BadFields();
        b.registered = true;
        b.finalizedAt = finalizedAt;
        OnyxLedger.Reveal[] memory rv = ledger.revealsOf(id, shard);
        uint32 miners;
        for (uint256 i = 0; i < rv.length; i++) {
            address m = rv[i].miner;
            if (rv[i].root != finalRoot || roleOf[id][shard][m] & MINER != 0) continue;
            if (ledger.commitOf(id, shard, m).canary) continue;
            roleOf[id][shard][m] |= MINER;
            miners++;
            _accept(m, finalizedAt);
        }
        uint32 validators;
        if (!closed) {
            address[] memory members = ledger.roundMembers(id);
            for (uint256 i = 0; i < members.length; i++) {
                address v = members[i];
                if (ledger.tallyOf(id, shard, v).agrees == 0) continue;
                roleOf[id][shard][v] |= VALIDATOR;
                validators++;
                _accept(v, finalizedAt);
            }
        }
        b.miners = miners;
        b.validators = validators;
        b.labelSet = f.labelSetHash;
        emit ShardRegistered(id, shard, miners, validators, f.labelSetHash);
    }

    /// @notice Open a level-2 observation book (R-REV-12); it pays only the treasury.
    function registerObservation(bytes32 fact) external {
        if (msg.sender != reporter) revert NotReporter();
        if (fact == bytes32(0)) revert BadFields();
        Book storage b = books[OBSERVATION_ROUND][fact];
        if (b.registered) revert AlreadyRegistered();
        b.registered = true;
        b.finalizedAt = uint64(block.number);
        emit ObservationRegistered(fact);
    }

    /// @notice Move what `who` earned on a shard into its withdrawable balance. Anyone may call.
    function claim(uint64 id, bytes32 shard, address who) external returns (uint256 owed) {
        Book storage b = books[id][shard];
        uint8 role = roleOf[id][shard][who];
        if (role & MINER != 0) {
            owed += b.perMiner - claimedMiner[id][shard][who];
            claimedMiner[id][shard][who] = b.perMiner;
        }
        if (role & VALIDATOR != 0) {
            owed += b.perValidator - claimedValidator[id][shard][who];
            claimedValidator[id][shard][who] = b.perValidator;
        }
        balanceOf[who] += owed;
        emit Claimed(id, shard, who, owed);
    }

    /// @notice Withdraw the caller's balance (pull payment).
    function withdraw() external nonReentrant {
        uint256 amount = balanceOf[msg.sender];
        balanceOf[msg.sender] = 0;
        paidOut += amount;
        if (!token.transfer(msg.sender, amount)) revert TransferFailed();
        emit Withdrawn(msg.sender, amount);
    }

    /// @notice Tokens here that no book or balance holds yet.
    function unallocated() public view returns (uint256) {
        return token.balanceOf(address(this)) + paidOut - allocated;
    }

    /// @notice The split of `amount`, as `OnyxRevenue.split` (R-REV-2, L9S-3).
    function split(uint256 amount, uint32 miners, uint32 validators, bool hasLabel)
        public
        view
        returns (uint256 perMiner, uint256 perValidator, uint256 label, uint256 toTreasury)
    {
        uint256 mc = amount * minersBps / BPS;
        uint256 vc = amount * validatorsBps / BPS;
        label = amount * labelsBps / BPS;
        if (validators == 0) vc = 0;
        if (!hasLabel) {
            mc += label;
            label = 0;
        }
        perMiner = miners == 0 ? 0 : mc / miners;
        perValidator = validators == 0 ? 0 : vc / validators;
        toTreasury = amount - perMiner * miners - perValidator * validators - label;
    }

    /// The label share goes to the payee the registry fixed for the set, or to the treasury when
    /// it has none (ADR-0069 draft 4 section 4): nothing is held for a payee named later.
    function _credit(uint64 id, bytes32 shard, uint128 amount) internal {
        Book storage b = books[id][shard];
        if (!b.registered) revert NotRegistered();
        (uint256 pm, uint256 pv, uint256 lc, uint256 tr) =
            split(amount, b.miners, b.validators, b.labelSet != bytes32(0));
        b.perMiner += uint128(pm);
        b.perValidator += uint128(pv);
        b.revenue += amount;
        if (lc != 0) {
            address payee = payees.labelPayeeOf(b.labelSet);
            if (payee == address(0)) tr += lc;
            else balanceOf[payee] += lc;
        }
        balanceOf[treasury] += tr;
        allocated += amount;
    }

    function _accept(address a, uint64 at) internal {
        if (at > lastAccepted[a]) lastAccepted[a] = at;
    }
}
