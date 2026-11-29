//! ADR-0069 on a local anvil (`scripts/forwarder-anvil.sh`, THREATS REV-1, REV1-LIST-1): the
//! Rust payment code against a deployed `OnyxRevenueV3`. The self-settle facilitator, pinned to
//! the contract's forwarders, pays an observation read to the contract itself through the token,
//! announces a metric list once, and pays a list read through `settleToList`; the client's pin
//! then reads `forwarderImpl()`, takes only the list's forwarder and checks on chain that the
//! list is announced and every member registered. The script checks the books afterwards.
//!
//! Local only: chain id 31337, a mock token that checks no signature (the fork test covers the
//! real token), fresh keys from the environment (`ONYX_FWD_OPERATOR_KEY`, gas only;
//! `ONYX_FWD_PAYER_KEY`, mock tokens only).

use onyx_api::client::PayToPin;
use onyx_api::evm_tx::Sender;
use onyx_api::forwarder::{ForwarderPin, ListAnnouncer, Pair};
use onyx_api::observations::OBSERVATION_ROUND;
use onyx_api::roots::{HttpJsonRpc, JsonRpc};
use onyx_api::self_settle::SelfSettle;
use onyx_api::x402::{
    exact_evm, Facilitator, FacilitatorRequest, HyperPost, PaymentPayload, PaymentRequired,
    PaymentRequirements, PaymentTerms, ResourceInfo, X402_VERSION,
};
use onyx_core::{keccak256, Hash32};
use serde_json::{json, Value};
use std::time::Duration;

type Res<T> = Result<T, Box<dyn std::error::Error>>;

const NETWORK: &str = "eip155:31337";
const PRICE: u128 = 2_500;

fn hex20(s: &str) -> Res<[u8; 20]> {
    Ok(hex::decode(s.trim_start_matches("0x"))?
        .try_into()
        .map_err(|_| "not 20 bytes")?)
}

fn hex32(s: &str) -> Res<[u8; 32]> {
    Ok(hex::decode(s.trim_start_matches("0x"))?
        .try_into()
        .map_err(|_| "not 32 bytes")?)
}

fn key(var: &str) -> Res<[u8; 32]> {
    hex32(&std::env::var(var).map_err(|_| format!("{var} is not set"))?)
}

fn ax(a: &[u8]) -> String {
    format!("0x{}", hex::encode(a))
}

/// A signed request paying `req` from `payer` with nonce `[n; 32]`.
fn request(payer: &[u8; 32], req: &PaymentRequirements, n: u8) -> Res<FacilitatorRequest> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let auth = exact_evm::Authorization {
        from: exact_evm::address(payer).ok_or("payer key")?,
        to: hex20(&req.pay_to)?,
        value: PRICE,
        valid_after: 0,
        valid_before: now + 600,
        nonce: [n; 32],
    };
    Ok(FacilitatorRequest {
        x402_version: X402_VERSION,
        payment_payload: PaymentPayload {
            x402_version: X402_VERSION,
            resource: None,
            accepted: req.clone(),
            payload: exact_evm::sign(payer, &auth, req).ok_or("sign")?,
        },
        payment_requirements: req.clone(),
    })
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Res<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [rpc, revenue, token, fact_a, fact_b] = args.as_slice() else {
        return Err("usage: forwarder-rehearsal RPC REVENUE_V3 TOKEN FACT_A FACT_B".into());
    };
    if !(rpc.starts_with("http://127.0.0.1:") || rpc.starts_with("http://localhost:")) {
        return Err("the rehearsal runs on a local anvil only".into());
    }
    let (revenue, token) = (hex20(revenue)?, hex20(token)?);
    let (a, b) = (hex32(fact_a)?, hex32(fact_b)?);
    let node = || HttpJsonRpc::new(rpc.clone(), HyperPost::for_rpc(Duration::from_secs(10)));
    let operator = key("ONYX_FWD_OPERATOR_KEY")?;
    let payer = key("ONYX_FWD_PAYER_KEY")?;

    // The forwarder implementation, read from the contract itself (as the node does at start).
    let sel = |s: &str| ax(&keccak256(s.as_bytes()).0[..4]);
    let word = node()
        .call(
            "eth_call",
            json!([{"to": ax(&revenue), "data": sel("forwarderImpl()")}, "latest"]),
        )
        .await?;
    let implementation = hex20(&word.as_str().ok_or("forwarderImpl")?[26..])?;
    let pin = ForwarderPin {
        revenue,
        implementation,
    };
    let sender = Sender::new(node(), 31_337, operator).ok_or("operator key")?;
    let f = SelfSettle::new(sender, revenue, token, NETWORK, Duration::from_secs(30))
        .with_forwarders(pin)?;
    let terms = |pay_to: [u8; 20]| PaymentTerms {
        network: NETWORK.into(),
        asset: ax(&token),
        pay_to: ax(&pay_to),
        max_timeout_seconds: 60,
        extra: Some(json!({"name": "USDC", "version": "2"})),
    };

    // 1. An observation read: paid to the contract itself, straight through the token.
    let obs = terms(revenue).requirements(PRICE as u64);
    let r1 = request(&payer, &obs, 1)?;
    let v = f.verify(&r1).await?;
    if !v.is_valid {
        return Err(format!("observation verify: {:?}", v.invalid_reason).into());
    }
    let s = f.settle_for(&r1, (OBSERVATION_ROUND, Hash32(a))).await?;
    if !s.success {
        return Err(format!("observation settle: {:?}", s.error_reason).into());
    }
    println!(
        "{}",
        json!({"step": "observation", "tx": s.transaction, "payTo": ax(&revenue)})
    );

    // 2. A metric list, announced once (the second call sends nothing).
    let mut list: Vec<Pair> = vec![(OBSERVATION_ROUND, a), (OBSERVATION_ROUND, b)];
    list.sort();
    // Announced in the background (THREATS REV1-RV-4): ask until it is.
    let mut tries = 0;
    while !f.ensure_announced(&list).await? {
        tries += 1;
        if tries > 60 {
            return Err("the list was not announced within a minute".into());
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    if !f.ensure_announced(&list).await? {
        return Err("an announced list was not remembered".into());
    }
    let list_fw = hex20(&pin.list_pay_to(&list).ok_or("list")?)?;
    println!("{}", json!({"step": "announce", "forwarder": ax(&list_fw)}));

    // 3. A list read: paid to the list's forwarder, credited 1/n to each member.
    let mut lr = terms(list_fw).requirements(PRICE as u64);
    lr.extra = Some(pin.list_extra(lr.extra.take(), &list));
    let r2 = request(&payer, &lr, 2)?;
    let v = f.verify(&r2).await?;
    if !v.is_valid {
        return Err(format!("list verify: {:?}", v.invalid_reason).into());
    }
    let s = f.settle_for(&r2, list[0].into_book()).await?;
    if !s.success {
        return Err(format!("list settle: {:?}", s.error_reason).into());
    }
    println!("{}", json!({"step": "list", "tx": s.transaction}));

    // 4. The client: the pin reads the forwarder implementation, takes only the list's
    // forwarder for a metric URL, and checks the list on chain before it would sign.
    let code = node()
        .call("eth_getCode", json!([ax(&revenue), "latest"]))
        .await?;
    let code = hex::decode(code.as_str().ok_or("code")?.trim_start_matches("0x"))?;
    let manifest: Value = json!({
        "chainId": 31_337, "revenue": ax(&revenue), "usdc": ax(&token),
        "revenueCodeHash": ax(&keccak256(&code).0), "revenueForwarders": true,
    });
    let verified = PayToPin::from_manifest(&manifest)?
        .check_code(&node())
        .await?;
    let pr = PaymentRequired {
        x402_version: X402_VERSION,
        error: None,
        resource: ResourceInfo {
            url: "http://127.0.0.1/v1/metrics/m.flow?subject=entity:a".into(),
            description: None,
            mime_type: None,
        },
        accepts: vec![lr.clone()],
        extensions: None,
    };
    let url = "http://127.0.0.1/v1/metrics/m.flow?subject=entity:a";
    let chosen = verified.select_for(&pr, url)?;
    let paid = verified.paid_list(chosen, url).ok_or("no list")?;
    verified.check_list(&node(), &paid).await?;
    // A list that was never announced is refused on chain.
    let unannounced = verified.check_list(&node(), &list[..1]).await.is_err();
    println!(
        "{}",
        json!({"step": "client", "listChecked": true, "unannouncedRefused": unannounced})
    );
    Ok(())
}

/// A list member as the served book.
trait IntoBook {
    fn into_book(self) -> (u64, Hash32);
}

impl IntoBook for Pair {
    fn into_book(self) -> (u64, Hash32) {
        (self.0, Hash32(self.1))
    }
}
