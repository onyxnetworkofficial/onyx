//! ADR-0069 "Before any code", check 1, the facilitator half: does a public x402 facilitator's
//! `/verify` accept a `payTo` that holds no code (a forwarder before its first sweep)? Base
//! Sepolia only (`eip155:84532`, Circle's test USDC). It calls `/verify` only, never `/settle`:
//! no token moves and nothing is sent to the chain.
//!
//! ```text
//! cargo run -p onyx-api --features http-client --example facilitator-codeless-check -- \
//!     PAYER_KEY_FILE [FACILITATOR_URL] [RPC_URL]
//! ```
//!
//! The payer's key is read from its 0600 file and never printed; the payer needs a little test
//! USDC (the check asks for 1,000 units, 0.001 USDC). Three requests, each signed afresh:
//! 1. to a fresh random address, checked on chain to hold no code: the facilitator must accept it;
//! 2. the same with a value above the payer's balance: a facilitator that reads balances refuses
//!    it, so the first answer is not a facilitator that accepts anything;
//! 3. signed by another key than the one it names: it must be refused.
//!
//! Exit 0 when 1 is accepted and 2 and 3 are refused; 1 otherwise. Each answer is printed.

use onyx_api::roots::{HttpJsonRpc, JsonRpc};
use onyx_api::x402::{
    exact_evm, Facilitator, FacilitatorRequest, HttpFacilitator, HyperPost, PaymentPayload,
    PaymentRequirements, PaymentTerms, X402_ORG_FACILITATOR, X402_VERSION,
};
use onyx_core::keccak256;
use serde_json::{json, Value};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

const NETWORK: &str = "eip155:84532";
const USDC: &str = "0x036cbd53842c5426634e7929541ec2318f3dcf7e";
const RPC: &str = "https://sepolia.base.org";
const VALUE: u128 = 1_000;

fn ax(a: &[u8]) -> String {
    format!("0x{}", hex::encode(a))
}

/// 32 bytes no earlier run used: the clock, the process and a label, hashed.
fn fresh(label: &str) -> Res<[u8; 32]> {
    let t = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    Ok(keccak256(format!("{label} {t} {}", std::process::id()).as_bytes()).0)
}

/// A request from `from` (signed with `signer`) paying `value` to `req.pay_to`.
fn request(
    signer: &[u8; 32],
    from: [u8; 20],
    req: &PaymentRequirements,
    value: u128,
    label: &str,
) -> Res<FacilitatorRequest> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let to: [u8; 20] = hex::decode(req.pay_to.trim_start_matches("0x"))?
        .try_into()
        .map_err(|_| "payTo is not 20 bytes")?;
    let auth = exact_evm::Authorization {
        from,
        to,
        value,
        valid_after: 0,
        valid_before: now + 300,
        nonce: fresh(label)?,
    };
    let mut req = req.clone();
    req.amount = value.to_string();
    Ok(FacilitatorRequest {
        x402_version: X402_VERSION,
        payment_payload: PaymentPayload {
            x402_version: X402_VERSION,
            resource: None,
            accepted: req.clone(),
            payload: exact_evm::sign(signer, &auth, &req).ok_or("sign")?,
        },
        payment_requirements: req,
    })
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Res<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(key_file) = args.first() else {
        return Err(
            "usage: facilitator-codeless-check PAYER_KEY_FILE [FACILITATOR_URL] [RPC_URL]".into(),
        );
    };
    let facilitator_url = args.get(1).map_or(X402_ORG_FACILITATOR, String::as_str);
    let rpc = args.get(2).map_or(RPC, String::as_str);
    let payer = onyx_coordinator::keyfile::read_key_file(std::path::Path::new(key_file))?;
    let from = exact_evm::address(&payer).ok_or("payer key")?;
    let node = HttpJsonRpc::new(rpc.to_string(), HyperPost::for_rpc(Duration::from_secs(20)));
    if node.call("eth_chainId", json!([])).await? != json!("0x14a34") {
        return Err("the RPC is not Base Sepolia (84532)".into());
    }

    // The payer's test USDC, and a fresh address with no code.
    let data = format!("0x70a08231{:0>64}", hex::encode(from));
    let word = node
        .call("eth_call", json!([{"to": USDC, "data": data}, "latest"]))
        .await?;
    let balance =
        u128::from_str_radix(word.as_str().ok_or("balance")?.trim_start_matches("0x"), 16)?;
    if balance < VALUE {
        return Err(format!("the payer holds {balance} units of test USDC, under {VALUE}").into());
    }
    let pay_to = &fresh("payTo")?[12..];
    let code = node
        .call("eth_getCode", json!([ax(pay_to), "latest"]))
        .await?;
    if code != json!("0x") {
        return Err("the fresh address holds code".into());
    }
    let req = PaymentTerms {
        network: NETWORK.into(),
        asset: USDC.into(),
        pay_to: ax(pay_to),
        max_timeout_seconds: 60,
        extra: Some(json!({"name": "USDC", "version": "2"})),
    }
    .requirements(VALUE as u64);
    let f = HttpFacilitator::new(facilitator_url, HyperPost::new(Duration::from_secs(30)));
    let other = fresh("another signer")?;
    let cases: [(&str, FacilitatorRequest, bool); 3] = [
        (
            "codeless payTo",
            request(&payer, from, &req, VALUE, "a")?,
            true,
        ),
        (
            "over the balance",
            request(&payer, from, &req, balance + 1, "b")?,
            false,
        ),
        (
            "signed by another key",
            request(&other, from, &req, VALUE, "c")?,
            false,
        ),
    ];
    let mut ok = true;
    for (what, r, want) in cases {
        let v = f.verify(&r).await;
        let (valid, answer): (Option<bool>, Value) = match &v {
            Ok(v) => (
                Some(v.is_valid),
                json!({"isValid": v.is_valid, "invalidReason": v.invalid_reason}),
            ),
            Err(e) => (None, json!({"error": e.to_string()})),
        };
        let pass = valid == Some(want);
        ok &= pass;
        println!(
            "{}",
            json!({"case": what, "payTo": ax(pay_to), "payer": ax(&from), "want": want,
                   "answer": answer, "pass": pass})
        );
    }
    if !ok {
        return Err("the facilitator's answers are not the ones the check expects".into());
    }
    println!(
        "{}",
        json!({"facilitator": facilitator_url, "codelessPayToAccepted": true})
    );
    Ok(())
}
