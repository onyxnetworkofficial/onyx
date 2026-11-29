//! `onyx-check`: check one Onyx API answer, or a payment offer before paying it (NS8, ADR-0047).
//!
//! ```text
//! onyx-check --answer answer.json --asked '{"kind":"proof","round":1,"shard":"0x…","index":0}' \
//!            --rpc https://sepolia.base.org --chain-id 84532 --contract 0x… \
//!            [--registry 0x… [--ladder-state ~/.onyx/ladders]]
//! onyx-check --answer - --asked @asked.json --unchecked
//! onyx-check --offer offer.json --manifest deploy.json --max-amount 10000 --rpc https://…
//! onyx-check --bulk rows.json --publisher ID --dataset ID [--min-version N] [--from N|DATE] [--to N|DATE] [--order asc|desc] [--page N] \
//!            (--rpc https://sepolia.base.org --chain-id 84532 --book 0x… | --unchecked) \
//!            [--history https://node [--keys 0x…,0x…] [--scan-keys-from N [--logs-range N]]]
//! onyx-check --successor answer.json --publisher ID --dataset ID \
//!            (--rpc https://sepolia.base.org --chain-id 84532 --book 0x… | --unchecked) \
//!            [--node https://node] [--keys 0x…,0x…] [--scan-keys-from N [--logs-range N]]
//! ```
//! Writes one JSON report to stdout. Exit 0 verified (or payable; for
//! `--successor`, the chain ends at a live dataset), 1 refused, 2 usage
//! error, 3 nothing decided (your node could not be read, your settings are
//! wrong, `--bulk` met a manifest header format newer than this check whose
//! root the publisher signed: update onyx-check, or `--successor` got no
//! successor answer, an old catalog or `--unchecked`), 4 (`--history`) every
//! check held but the publisher has since removed the dataset with a
//! tombstone (ADR-0059 amendment 4), or (`--successor`) the chain ends
//! otherwise: removed, retracted, not listed, no links, a cycle or too long
//! (amendment 6).

use onyx_api::roots::HttpJsonRpc;
use onyx_api::x402::{check_facilitator_url, HyperPost};
use onyx_check::{
    address, check_bulk, check_offer_for, check_on_bound, check_unchecked, parse_asked, Bind, Node,
    UsageError, MAX_ANSWER_BYTES,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Read;
use std::time::Duration;

const USAGE: &str = "usage: onyx-check --answer <file|-> --asked <json|@file> \
(--rpc <url> --chain-id <n> --contract <0x…> [--registry <0x…> [--ladder-state <dir>]] \
| --unchecked)\n   or: onyx-check --offer <file|-> \
--manifest <file> --max-amount <n> --rpc <url> [--url <the URL you asked>]\n   or: onyx-check --bulk <file|-> --publisher <id> --dataset <id> [--min-version <n>] [--from <n|date>] [--to <n|date>] [--order asc|desc] [--page <n>] \
(--rpc <url> --chain-id <n> --book <0x…> | --unchecked) \
[--history <node url> [--keys <0x…,0x…>] [--scan-keys-from <block> [--logs-range <n>]]]\n   \
or: onyx-check --successor <file|-> --publisher <id> --dataset <id> \
(--rpc <url> --chain-id <n> --book <0x…> | --unchecked) [--node <node url>] \
[--keys <0x…,0x…>] [--scan-keys-from <block> [--logs-range <n>]]";

/// Each node call gives up after this long.
const RPC_TIMEOUT: Duration = Duration::from_secs(20);
/// Each catalog files or manifest GET of `--history` gives up after this long
/// (an answer is at most about 24 MiB).
const HISTORY_TIMEOUT: Duration = Duration::from_secs(120);

enum Mode {
    Answer {
        answer: String,
        asked: String,
        node: Option<Node>,
        bind: Bind,
    },
    Offer {
        offer: String,
        manifest: String,
        max_amount: u128,
        rpc: String,
        url: Option<String>,
    },
    Bulk {
        answer: String,
        asked: onyx_check::BulkAsked,
        node: Option<(String, u64, [u8; 20])>,
        history: Option<onyx_api::bulk_history::HistoryOpts>,
    },
    Successor {
        answer: String,
        publisher: String,
        dataset: String,
        node: Option<(String, u64, [u8; 20])>,
        opts: onyx_api::bulk_successor::SuccessorOpts,
    },
}

const VALUED: &[&str] = &[
    "--answer",
    "--asked",
    "--rpc",
    "--chain-id",
    "--contract",
    "--registry",
    "--ladder-state",
    "--offer",
    "--manifest",
    "--max-amount",
    "--url",
    "--bulk",
    "--from",
    "--to",
    "--order",
    "--page",
    "--book",
    "--publisher",
    "--dataset",
    "--min-version",
    "--history",
    "--keys",
    "--scan-keys-from",
    "--logs-range",
    "--successor",
    "--node",
];

fn parse_args(mut it: impl Iterator<Item = String>) -> Result<Mode, UsageError> {
    let mut v: BTreeMap<String, String> = BTreeMap::new();
    let mut unchecked = false;
    while let Some(a) = it.next() {
        match a.as_str() {
            "--unchecked" => unchecked = true,
            "-h" | "--help" => return Err(UsageError(USAGE.into())),
            k if VALUED.contains(&k) => {
                let val = it
                    .next()
                    .ok_or_else(|| UsageError(format!("{a} needs a value")))?;
                if v.insert(a.clone(), val).is_some() {
                    return Err(UsageError(format!("{a} given twice")));
                }
            }
            _ => return Err(UsageError(format!("unknown argument {a}\n{USAGE}"))),
        }
    }
    if let Some(answer) = v.remove("--successor") {
        return successor_args(answer, v, unchecked);
    }
    if let Some(answer) = v.remove("--bulk") {
        // A key, or a UTC date as the rows route takes it for a day or time
        // key (`--to` with a date alone: the whole day).
        let int = |k: &str, v: Option<String>| {
            v.map(|x| {
                x.parse::<i128>()
                    .ok()
                    .or_else(|| onyx_api::bulk_serve::parse_time(&x, k == "--to"))
                    .ok_or_else(|| {
                        UsageError(format!(
                            "{k}: not a whole number or a UTC date (2026-01-31 or 2026-01-31T00:00:00Z): {x}"
                        ))
                    })
            })
            .transpose()
        };
        let from = int("--from", v.remove("--from"))?;
        let to = int("--to", v.remove("--to"))?;
        // The order and page asked (review NEWC-R1 M1): never read from the
        // answer.
        let desc = match v.remove("--order").as_deref() {
            None | Some("asc") => false,
            Some("desc") => true,
            Some(x) => return Err(UsageError(format!("--order: asc or desc, not {x}"))),
        };
        let page = v
            .remove("--page")
            .map(|x| {
                x.parse::<u64>()
                    .map_err(|_| UsageError(format!("--page: not a whole number: {x}")))
            })
            .transpose()?
            .unwrap_or(0);
        let publisher = v.remove("--publisher").ok_or_else(|| {
            UsageError("--bulk needs --publisher: the publisher you asked for".into())
        })?;
        let dataset = v.remove("--dataset").ok_or_else(|| {
            UsageError("--bulk needs --dataset: the dataset you asked for".into())
        })?;
        let min_version = v
            .remove("--min-version")
            .map(|x| {
                x.parse::<u32>()
                    .map_err(|_| UsageError(format!("--min-version: not a number: {x}")))
            })
            .transpose()?
            .unwrap_or(1);
        let node = match (
            v.remove("--rpc"),
            v.remove("--chain-id"),
            v.remove("--book"),
            unchecked,
        ) {
            (Some(rpc), Some(c), Some(b), false) => {
                rpc_url(&rpc)?;
                let c = c
                    .parse::<u64>()
                    .map_err(|_| UsageError(format!("--chain-id: not a number: {c}")))?;
                Some((rpc, c, address(&b)?))
            }
            (None, None, None, true) => None,
            _ => {
                return Err(UsageError(format!(
                    "--bulk needs your own chain node (--rpc, --chain-id, --book) or --unchecked\n{USAGE}"
                )))
            }
        };
        let history = match v.remove("--history") {
            None => None,
            Some(url) => {
                if node.is_none() {
                    return Err(UsageError(
                        "--history reads the book: it needs --rpc, --chain-id and --book".into(),
                    ));
                }
                check_facilitator_url(&url).map_err(|e| UsageError(format!("--history: {e}")))?;
                let keys = v
                    .remove("--keys")
                    .map(|k| k.split(',').map(address).collect::<Result<Vec<_>, _>>())
                    .transpose()?
                    .unwrap_or_default();
                let num = |k: &str, x: Option<String>| {
                    x.map(|x| {
                        x.parse::<u64>()
                            .map_err(|_| UsageError(format!("{k}: not a number: {x}")))
                    })
                    .transpose()
                };
                let scan_from = num("--scan-keys-from", v.remove("--scan-keys-from"))?;
                let logs_range = num("--logs-range", v.remove("--logs-range"))?.unwrap_or(200);
                Some(onyx_api::bulk_history::HistoryOpts {
                    node: url,
                    keys,
                    scan_from,
                    logs_range,
                })
            }
        };
        if let Some(k) = v.keys().next() {
            return Err(UsageError(format!(
                "{k} is not an option of --bulk{}\n{USAGE}",
                if ["--keys", "--scan-keys-from", "--logs-range"].contains(&k.as_str()) {
                    " without --history"
                } else {
                    ""
                }
            )));
        }
        return Ok(Mode::Bulk {
            answer,
            asked: onyx_check::BulkAsked {
                publisher,
                dataset,
                min_version,
                from,
                to,
                desc,
                page,
            },
            node,
            history,
        });
    }
    if let Some(offer) = v.remove("--offer") {
        let manifest = v
            .remove("--manifest")
            .ok_or_else(|| UsageError("--manifest is required with --offer".into()))?;
        let max = v.remove("--max-amount").ok_or_else(|| {
            UsageError(
                "--max-amount is required with --offer (your limit, in the token's smallest unit)"
                    .into(),
            )
        })?;
        let max_amount = max
            .parse::<u128>()
            .map_err(|_| UsageError(format!("--max-amount: not a whole number: {max}")))?;
        let rpc = v.remove("--rpc").ok_or_else(|| {
            UsageError(
                "--rpc is required with --offer (no offer is checked without your node)".into(),
            )
        })?;
        rpc_url(&rpc)?;
        let url = v.remove("--url");
        if unchecked || !v.is_empty() {
            return Err(UsageError(format!(
                "--offer takes only --manifest, --max-amount, --rpc and --url\n{USAGE}"
            )));
        }
        return Ok(Mode::Offer {
            offer,
            manifest,
            max_amount,
            rpc,
            url,
        });
    }
    let answer = v
        .remove("--answer")
        .ok_or_else(|| UsageError(format!("--answer is required\n{USAGE}")))?;
    let asked = v
        .remove("--asked")
        .ok_or_else(|| UsageError(format!("--asked is required\n{USAGE}")))?;
    let chain_id = v
        .remove("--chain-id")
        .map(|c| {
            c.parse::<u64>()
                .map_err(|_| UsageError(format!("--chain-id: not a number: {c}")))
        })
        .transpose()?;
    let contract = v.remove("--contract").map(|c| address(&c)).transpose()?;
    let bind = Bind {
        registry: v.remove("--registry").map(|c| address(&c)).transpose()?,
        ladder_state: v.remove("--ladder-state").map(std::path::PathBuf::from),
    };
    if bind.ladder_state.is_some() && bind.registry.is_none() {
        return Err(UsageError("--ladder-state needs --registry".into()));
    }
    if unchecked && bind.registry.is_some() {
        return Err(UsageError(
            "--registry is read on your node: not with --unchecked".into(),
        ));
    }
    let rpc = v.remove("--rpc");
    if let Some(k) = v.keys().next() {
        return Err(UsageError(format!("{k} is only for --offer\n{USAGE}")));
    }
    let node = match (rpc, chain_id, contract, unchecked) {
        (Some(rpc), Some(chain_id), Some(contract), false) => {
            rpc_url(&rpc)?;
            Some(Node {
                rpc,
                chain_id,
                contract,
            })
        }
        (None, None, None, true) => None,
        (None, None, None, false) => {
            return Err(UsageError(format!(
                "name your own chain node (--rpc, --chain-id, --contract), or pass --unchecked \
                 to skip the root read (the answer is then NOT VERIFIED ON CHAIN)\n{USAGE}"
            )))
        }
        (_, _, _, true) => return Err(UsageError("--unchecked with a node: pick one".into())),
        _ => {
            return Err(UsageError(
                "--rpc, --chain-id and --contract go together".into(),
            ))
        }
    };
    Ok(Mode::Answer {
        answer,
        asked,
        node,
        bind,
    })
}

/// `--successor` (ADR-0059 amendment 6 item 7): the answer, the publisher
/// and dataset asked, your chain node or `--unchecked`, and what the chain
/// part reads.
fn successor_args(
    answer: String,
    mut v: BTreeMap<String, String>,
    unchecked: bool,
) -> Result<Mode, UsageError> {
    let publisher = v.remove("--publisher").ok_or_else(|| {
        UsageError("--successor needs --publisher: the publisher you asked for".into())
    })?;
    let dataset = v.remove("--dataset").ok_or_else(|| {
        UsageError("--successor needs --dataset: the removed dataset you asked for".into())
    })?;
    let node = match (
        v.remove("--rpc"),
        v.remove("--chain-id"),
        v.remove("--book"),
        unchecked,
    ) {
        (Some(rpc), Some(c), Some(b), false) => {
            rpc_url(&rpc)?;
            let c = c
                .parse::<u64>()
                .map_err(|_| UsageError(format!("--chain-id: not a number: {c}")))?;
            Some((rpc, c, address(&b)?))
        }
        (None, None, None, true) => None,
        _ => {
            return Err(UsageError(format!(
                "--successor needs your own chain node (--rpc, --chain-id, --book) or --unchecked\n{USAGE}"
            )))
        }
    };
    let base = v
        .remove("--node")
        .map(|u| {
            check_facilitator_url(&u)
                .map(|()| u)
                .map_err(|e| UsageError(format!("--node: {e}")))
        })
        .transpose()?;
    let keys = v
        .remove("--keys")
        .map(|k| k.split(',').map(address).collect::<Result<Vec<_>, _>>())
        .transpose()?
        .unwrap_or_default();
    let num = |k: &str, x: Option<String>| {
        x.map(|x| {
            x.parse::<u64>()
                .map_err(|_| UsageError(format!("{k}: not a number: {x}")))
        })
        .transpose()
    };
    let scan_from = num("--scan-keys-from", v.remove("--scan-keys-from"))?;
    let logs_range = num("--logs-range", v.remove("--logs-range"))?;
    if logs_range.is_some() && scan_from.is_none() {
        return Err(UsageError("--logs-range goes with --scan-keys-from".into()));
    }
    if node.is_none() && (!keys.is_empty() || scan_from.is_some()) {
        return Err(UsageError(
            "--keys and --scan-keys-from are read on your chain node: not with --unchecked".into(),
        ));
    }
    if let Some(k) = v.keys().next() {
        return Err(UsageError(format!(
            "{k} is not an option of --successor\n{USAGE}"
        )));
    }
    Ok(Mode::Successor {
        answer,
        publisher,
        dataset,
        node,
        opts: onyx_api::bulk_successor::SuccessorOpts {
            node: base,
            keys,
            scan_from,
            logs_range: logs_range.unwrap_or(200),
        },
    })
}

/// HTTPS, or http only to this machine: the transport's own rule, checked
/// here so a wrong URL is a usage error, not a node that "may come back".
fn rpc_url(url: &str) -> Result<(), UsageError> {
    check_facilitator_url(url).map_err(|e| UsageError(format!("--rpc: {e}")))
}

fn read_capped(r: impl Read, what: &str) -> Result<Vec<u8>, UsageError> {
    let mut buf = Vec::new();
    r.take(MAX_ANSWER_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|e| UsageError(format!("{what}: {e}")))?;
    if buf.len() as u64 > MAX_ANSWER_BYTES {
        return Err(UsageError(format!(
            "{what}: larger than {MAX_ANSWER_BYTES} bytes"
        )));
    }
    Ok(buf)
}

/// JSON from a file, `-` (stdin) or, when `inline`, the text itself
/// (`@file` for a file).
fn json_arg(arg: &str, what: &str, inline: bool) -> Result<Value, UsageError> {
    let bytes = if arg == "-" {
        read_capped(std::io::stdin().lock(), what)?
    } else {
        let path = match (inline, arg.strip_prefix('@')) {
            (true, None) => {
                return serde_json::from_str(arg)
                    .map_err(|e| UsageError(format!("{what} is not JSON: {e}")))
            }
            (true, Some(p)) => p,
            (false, _) => arg,
        };
        let f = std::fs::File::open(path).map_err(|e| UsageError(format!("{what} {path}: {e}")))?;
        read_capped(f, what)?
    };
    serde_json::from_slice(&bytes).map_err(|e| UsageError(format!("{what} is not JSON: {e}")))
}

fn runtime() -> Result<tokio::runtime::Runtime, UsageError> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| UsageError(format!("runtime: {e}")))
}

fn run() -> Result<(Value, i32), UsageError> {
    match parse_args(std::env::args().skip(1))? {
        Mode::Answer {
            answer,
            asked,
            node,
            bind,
        } => {
            let answer = json_arg(&answer, "answer", false)?;
            let asked = parse_asked(&json_arg(&asked, "asked", true)?)?;
            let outcome = match node {
                None => check_unchecked(&answer, &asked),
                Some(n) => {
                    let rpc = HttpJsonRpc::new(n.rpc, HyperPost::for_rpc(RPC_TIMEOUT));
                    runtime()?.block_on(check_on_bound(
                        &answer, &asked, rpc, n.chain_id, n.contract, &bind,
                    ))
                }
            };
            Ok((outcome.report(), outcome.code()))
        }
        Mode::Bulk {
            answer,
            asked,
            node,
            history,
        } => {
            let answer = json_arg(&answer, "answer", false)?;
            match (node, history) {
                (None, _) => {
                    let o = runtime()?.block_on(check_bulk(&answer, &asked, None));
                    Ok((o.report(), o.code()))
                }
                (Some((url, chain, book)), None) => {
                    let rpc = HttpJsonRpc::new(url, HyperPost::for_rpc(RPC_TIMEOUT));
                    let o =
                        runtime()?.block_on(check_bulk(&answer, &asked, Some((&rpc, chain, book))));
                    Ok((o.report(), o.code()))
                }
                (Some((url, chain, book)), Some(h)) => {
                    let rpc = HttpJsonRpc::new(url, HyperPost::for_rpc(RPC_TIMEOUT));
                    let get = onyx_api::storage::HyperGet::new(HISTORY_TIMEOUT);
                    Ok(runtime()?.block_on(onyx_check::check_bulk_history(
                        &answer,
                        &asked,
                        (&rpc, chain, book),
                        &get,
                        &h,
                    )))
                }
            }
        }
        Mode::Successor {
            answer,
            publisher,
            dataset,
            node,
            opts,
        } => {
            let answer = json_arg(&answer, "answer", false)?;
            let get = onyx_api::storage::HyperGet::new(HISTORY_TIMEOUT);
            let o = match node {
                None => runtime()?.block_on(onyx_api::bulk_successor::check_successor_unchecked(
                    &get,
                    &answer,
                    &publisher,
                    &dataset,
                    opts.node.as_deref(),
                )),
                Some((url, chain, book)) => {
                    let rpc = HttpJsonRpc::new(url, HyperPost::for_rpc(RPC_TIMEOUT));
                    runtime()?.block_on(onyx_api::bulk_successor::check_successor(
                        &get, &rpc, chain, book, &answer, &publisher, &dataset, &opts,
                    ))
                }
            };
            Ok((o.report(), o.code()))
        }
        Mode::Offer {
            offer,
            manifest,
            max_amount,
            rpc,
            url,
        } => {
            let offer = json_arg(&offer, "offer", false)?;
            let manifest = json_arg(&manifest, "manifest", false)?;
            let rpc = HttpJsonRpc::new(rpc, HyperPost::for_rpc(RPC_TIMEOUT));
            let o = runtime()?.block_on(check_offer_for(
                &offer,
                &manifest,
                url.as_deref(),
                max_amount,
                &rpc,
            ));
            Ok((o.report(), o.code()))
        }
    }
}

fn main() {
    let (report, code) = match run() {
        Ok(r) => r,
        Err(UsageError(m)) => (
            json!({"ok": false, "decided": false, "code": "usage", "error": m}),
            2,
        ),
    };
    println!("{report}");
    std::process::exit(code);
}
