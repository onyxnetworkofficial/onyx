//! The shipped TLS proxy config, `deploy/caddy/Caddyfile` (ROADMAP L11,
//! THREATS.md M7-7), checked against the server it fronts, so the two cannot
//! drift apart: every onyx-api route is proxied and nothing else, the header
//! cap fits a full payment header, the write timeout covers the server's own
//! deadlines, and the client's `X-Forwarded-For` is never believed. The live
//! run behind Caddy is docs/audit/2026-10-15-tls-front.md.

use onyx_api::ApiConfig;

const CADDYFILE: &str = include_str!("../../../deploy/caddy/Caddyfile");
const API_LIB: &str = include_str!("../../onyx-api/src/lib.rs");
/// The level-5 track routes (ROADMAP C6), merged into the router by the node.
const API_SIGNED: &str = include_str!("../../onyx-api/src/signed_serve.rs");
const API_SUBMIT: &str = include_str!("../../onyx-api/src/submit.rs");
/// Publisher pointers (ADR-0066 item 7), merged into the router by the node.
const API_POINTERS: &str = include_str!("../../onyx-api/src/publishers.rs");
const API_TRACK: &str = include_str!("../../onyx-api/src/track_serve.rs");
const API_LABELS: &str = include_str!("../../onyx-api/src/labels_serve.rs");
/// The bounty board (north-star loop NL9), merged into the router by the node.
const API_WANTS: &str = include_str!("../../onyx-api/src/wants.rs");
/// Bulk datasets (CL5, ADR-0059): read routes under the guard, uploads outside it.
const API_BULK: &str = include_str!("../../onyx-api/src/bulk_serve.rs");
/// Credits and the relay (CL6, ADR-0056), merged into the router by the node.
const API_CREDITS: &str = include_str!("../../onyx-api/src/credits.rs");

/// The node's side of the usage counts (READINESS A9) and where it builds its router.
const NODE_USAGE: &str = include_str!("../src/usage.rs");
const NODE_APP: &str = include_str!("../src/app.rs");
const API_USAGE: &str = include_str!("../../onyx-api/src/usage.rs");

/// The config without comments, one trimmed line each.
fn lines() -> Vec<&'static str> {
    CADDYFILE
        .lines()
        .map(|l| l.split('#').next().unwrap_or("").trim())
        .filter(|l| !l.is_empty())
        .collect()
}

/// The arguments of the first line starting with `key `.
fn args(key: &str) -> Vec<&'static str> {
    let l = lines()
        .into_iter()
        .find(|l| l.split_whitespace().next() == Some(key))
        .unwrap_or_else(|| panic!("no {key} line in the Caddyfile"));
    l.split_whitespace().skip(1).collect()
}

/// How many lines start with `key `.
fn count(key: &str) -> usize {
    lines()
        .into_iter()
        .filter(|l| l.split_whitespace().next() == Some(key))
        .count()
}

fn secs(v: &str) -> u64 {
    v.strip_suffix('s')
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("{v:?} is not whole seconds"))
}

fn kib(v: &str) -> usize {
    v.strip_suffix("KiB")
        .and_then(|n| n.parse::<usize>().ok())
        .unwrap_or_else(|| panic!("{v:?} is not KiB"))
        * 1024
}

/// The `/v1/...` paths of one function's body in `src`.
fn routes_of(src: &'static str, sig: &str) -> Vec<&'static str> {
    let body = src
        .split(sig)
        .nth(1)
        .and_then(|r| r.split("\n}\n").next())
        .unwrap_or_else(|| panic!("no {sig} in the onyx-api source"));
    body.split('"').filter(|s| s.starts_with("/v1/")).collect()
}

/// The `/v1/...` paths a node serves, read from the source: `onyx_api::router_with` and the
/// track routes the node merges into it (ROADMAP C6; C20 adds the log and history pages; C23
/// the registry).
fn api_routes() -> Vec<&'static str> {
    let mut routes = routes_of(API_LIB, "pub fn router_with(");
    assert!(routes.len() >= 7, "found only {routes:?}");
    let track = routes_of(API_TRACK, "pub fn routes(");
    assert_eq!(track.len(), 5, "track routes {track:?}");
    routes.extend(track);
    routes.extend(routes_of(API_SIGNED, "pub fn routes("));
    // ROADMAP D30 (PP3): salted label rows.
    routes.extend(routes_of(API_LABELS, "pub fn routes("));
    // North-star loop NL9: the bounty board (GET, and POST in the @submit group).
    routes.extend(routes_of(API_WANTS, "pub fn routes("));
    routes.push("/v1/submit/{id}");
    // ADR-0066 item 7: the pointer's receipt in @api (its POST is in the @submit group, below).
    routes.push("/v1/publishers/pointer/{id}");
    // CL5: bulk datasets (reads in @api; the two uploads in @bulk_upload).
    routes.extend(routes_of(API_BULK, "pub fn routes("));
    routes.extend(routes_of(API_BULK, "pub fn upload_routes("));
    // CL6: credits reads in @api, the relay's POST in @submit.
    routes.extend(routes_of(API_CREDITS, "pub fn routes("));
    routes
}

#[test]
fn every_api_route_is_proxied_and_nothing_else() {
    // The three bounded method groups are checked below; no hidden proxy blocks.
    for key in ["path", "method", "reverse_proxy"] {
        assert_eq!(count(key), 3, "{key} lines in the Caddyfile");
    }
    assert_eq!(count("@api"), 1);
    assert_eq!(count("@submit"), 1);
    assert_eq!(count("@bulk_upload"), 1);
    assert_eq!(count("handle"), 4);
    let patterns = args("path");
    assert!(!patterns.is_empty());
    let covers = |p: &str, route: &str| match p.strip_suffix('*') {
        Some(prefix) => route.starts_with(prefix) && route.len() > prefix.len(),
        None => p == route,
    };
    for route in api_routes() {
        assert!(
            patterns.iter().any(|p| covers(p, route)),
            "onyx-api route {route} is not proxied by deploy/caddy/Caddyfile"
        );
    }
    for p in &patterns {
        assert!(p.starts_with("/v1/"), "{p} proxies more than the API");
        assert!(
            api_routes().iter().any(|r| covers(p, r)),
            "{p} matches no onyx-api route"
        );
    }
    // Read routes remain GET/HEAD only; the separate group admits exactly the two POSTs.
    assert_eq!(args("method"), ["GET", "HEAD"]);
    assert!(lines().contains(&"respond \"not found\" 404"));
    // Port 80 only redirects (an explicit block, so the server options
    // apply to it too).
    assert!(lines().contains(&"redir https://{host}{uri} 308"));
    assert!(lines().contains(&"http://{$ONYX_CADDY_DOMAIN} {"));
    assert!(lines().contains(&"https://{$ONYX_CADDY_DOMAIN} {"));
}

#[test]
fn tls_hsts_and_loopback_upstream() {
    assert_eq!(args("tls"), ["{$ONYX_CADDY_TLS}"]);
    let hsts = args("Strict-Transport-Security").join(" ");
    let age: u64 = hsts
        .trim_matches('"')
        .strip_prefix("max-age=")
        .and_then(|a| a.split(';').next())
        .and_then(|a| a.parse().ok())
        .expect("max-age");
    assert!(age >= 31_536_000, "HSTS max-age {age} under a year");
    // Also on Caddy's own errors (413, 502), which skip the site's header
    // handler (review finding, TLS-7).
    assert_eq!(count("Strict-Transport-Security"), 2);
    assert_eq!(count("handle_errors"), 1);
    // HTTP/1.1 only, so a per-address connection cap bounds requests in
    // flight too (TLS-2).
    assert_eq!(args("protocols"), ["h1"]);
    // onyx-node binds loopback (it refuses anything else without an opt-in).
    let upstream = args("reverse_proxy")[0];
    assert!(
        upstream.ends_with(":127.0.0.1:8080}"),
        "upstream {upstream} is not loopback by default"
    );
}

#[test]
fn the_clients_forwarded_for_is_never_believed() {
    // Without trusted_proxies Caddy drops the client's X-Forwarded-For and
    // sends the client's address; onyx-node trusts only Caddy
    // (ONYX_TRUSTED_PROXIES=127.0.0.1), so a client cannot pick its own
    // rate-limit key. No header_up may rewrite it either.
    for l in lines() {
        assert!(!l.contains("trusted_proxies"), "{l}");
        assert!(!l.to_ascii_lowercase().contains("x-forwarded-for"), "{l}");
    }
}

/// THREATS PTR-R2-L2: the node refuses a browser's POST whose `Origin` is not the `Host` it
/// receives (`onyx_api`'s same-site rule on the public write routes), so the proxy must pass
/// the browser's `Host` on unchanged. Caddy does by default; neither shipped config may set
/// it (`header_up Host ...`), or the site's own forms would be refused.
#[test]
fn no_caddyfile_rewrites_the_host_header() {
    for (name, text) in [
        ("Caddyfile", CADDYFILE),
        ("onyx-web.Caddyfile", WEB_CADDYFILE),
    ] {
        for l in text
            .lines()
            .map(|l| l.split('#').next().unwrap_or("").trim())
        {
            let words: Vec<String> = l.split_whitespace().map(str::to_ascii_lowercase).collect();
            let sets_host = words.first().is_some_and(|w| w == "header_up")
                && words
                    .get(1)
                    .is_some_and(|w| matches!(w.trim_start_matches(['+', '-', '?', '>']), "host"));
            assert!(!sets_host, "{name}: {l}");
        }
        assert!(text.contains("reverse_proxy"), "{name} proxies to the node");
    }
    // The rule this guards is the one the node applies.
    let lib = include_str!("../../onyx-api/src/lib.rs");
    assert!(lib.contains("pub(crate) fn same_site_only(") && lib.contains("header::HOST"));
}

#[test]
fn limits_fit_the_server() {
    let api = ApiConfig::default();
    // A full PAYMENT-SIGNATURE header plus the rest of the request.
    let header_cap = kib(args("max_header_size")[0]);
    assert!(
        header_cap >= onyx_api::x402::MAX_PAYMENT_HEADER + 8 * 1024,
        "max_header_size {header_cap} cannot carry a {} byte payment header",
        onyx_api::x402::MAX_PAYMENT_HEADER
    );
    // No route reads a request body: the cap stays a token one, and the
    // proxy reads past it before dialing, so the 413 does not depend on
    // when onyx-node answers (a 2 KiB body passed without the buffer).
    let cap = kib(args("max_size")[0]);
    assert!(cap <= 1024);
    assert!(kib(args("request_buffers")[0]) > cap);
    // A response may take the request deadline plus the send timeout.
    let write = secs(args("write")[0]);
    assert!(
        write > (api.request_timeout + api.send_timeout).as_secs(),
        "write {write}s cuts responses onyx-node still sends"
    );
    // The proxy waits for the answer at least as long as the server works on it.
    assert!(secs(args("response_header_timeout")[0]) > api.request_timeout.as_secs());
    // Slow headers end at the proxy no later than at the server (default 10 s).
    assert!(secs(args("read_header")[0]) <= 10);
}

/// Arguments inside one explicitly named nested Caddy block.
fn block_args(marker: &str, key: &str) -> Vec<&'static str> {
    let ls = lines();
    let start = ls
        .iter()
        .position(|l| *l == format!("{marker} {{"))
        .expect("block");
    let mut depth = 1;
    for l in &ls[start + 1..] {
        if *l == "}" {
            depth -= 1;
        }
        if depth == 0 {
            break;
        }
        if l.split_whitespace().next() == Some(key) {
            return l.split_whitespace().skip(1).collect();
        }
        if l.ends_with(" {") {
            depth += 1;
        }
    }
    panic!("no {key} in {marker}")
}

#[test]
fn submission_methods_body_caps_and_all_extra_routes_match_the_node() {
    let routes = routes_of(API_SUBMIT, "pub fn routes(");
    assert_eq!(
        routes,
        ["/v1/submit/check", "/v1/submit", "/v1/submit/{id}"]
    );
    assert!(API_SUBMIT.contains(".route(\"/v1/submit/check\", post(check))"));
    assert!(API_SUBMIT.contains(".route(\"/v1/submit\", post(submit))"));
    assert!(API_SUBMIT.contains(".route(\"/v1/submit/{id}\", get(status))"));
    assert_eq!(block_args("@submit", "method"), ["POST"]);
    assert_eq!(
        block_args("@submit", "path"),
        [
            "/v1/submit",
            "/v1/submit/check",
            "/v1/wants",
            "/v1/relay",
            "/v1/publishers/pointer"
        ]
    );
    // ADR-0066 item 7: the pointer's POST rides in the same bounded group; the node refuses
    // more than 1 KiB. Its receipt is a GET in @api. The node mounts both only with its setting.
    assert_eq!(
        routes_of(API_POINTERS, "pub fn routes("),
        ["/v1/publishers/pointer", "/v1/publishers/pointer/{id}"]
    );
    assert!(API_POINTERS.contains(".route(\"/v1/publishers/pointer\", post(send))"));
    assert!(API_POINTERS.contains(".route(\"/v1/publishers/pointer/{id}\", get(status))"));
    const { assert!(onyx_api::publishers::MAX_BODY < onyx_api::submit::MAX_BODY) };
    assert!(args("path").contains(&"/v1/publishers/pointer/*"));
    // CL6: the relay's POST rides in the same bounded group; the node refuses more than 8 KiB.
    assert_eq!(
        routes_of(API_CREDITS, "pub fn relay_routes("),
        ["/v1/relay"]
    );
    const { assert!(onyx_api::credits::MAX_RELAY_BODY < onyx_api::submit::MAX_BODY) };
    // NL9: the board posts a want in the same bounded group; the node caps it far lower.
    assert_eq!(
        routes_of(API_WANTS, "pub fn routes("),
        ["/v1/wants", "/v1/wants"]
    );
    assert!(API_WANTS.contains(".route(\"/v1/wants\", get(board))"));
    assert!(API_WANTS.contains(".route(\"/v1/wants\", post(post_want))"));
    const { assert!(onyx_api::wants::MAX_WANTS_BODY < onyx_api::submit::MAX_BODY) };
    assert_eq!(
        kib(block_args("handle @submit", "max_size")[0]),
        onyx_api::submit::MAX_BODY
    );
    assert!(kib(block_args("handle @submit", "request_buffers")[0]) > onyx_api::submit::MAX_BODY);
    assert_eq!(
        block_args("handle @submit", "reverse_proxy"),
        block_args("handle @api", "reverse_proxy")
    );
    assert!(
        secs(block_args("handle @submit", "response_header_timeout")[0])
            > ApiConfig::default().request_timeout.as_secs()
    );
    let app = include_str!("../src/app.rs");
    assert!(app.contains("crate::submissions::open(c.submissions.as_deref())"));
    assert!(app.contains(".merge(intake)"));
    assert!(app.contains("crate::pointers::routes(c.publisher_pointers.as_deref())"));
    assert!(app.contains(".merge(pointers)"));
    assert!(app.contains("onyx_api::credits::relay_routes(st)"));
    assert!(app.contains("router_with(state, extra)"));
}

/// CL5 (ADR-0059): the bulk uploads are a separate POST/PUT group whose body cap holds one 64 MiB
/// shard and whose answer wait covers the node's upload deadline; the routes are the node's.
#[test]
fn bulk_upload_group_matches_the_node() {
    assert_eq!(
        routes_of(API_BULK, "pub fn upload_routes("),
        [
            "/v1/bulk/manifests",
            "/v1/bulk/catalogs",
            "/v1/bulk/{publisher}/{dataset}/shards/{root}"
        ]
    );
    // rustfmt may break a long `.route(` call over lines: compare without whitespace.
    let flat: String = API_BULK.split_whitespace().collect();
    assert!(flat.contains(".route(\"/v1/bulk/manifests\",post(post_manifest))"));
    // ADR-0059 amendment 1: catalogs go up through the same group.
    assert!(flat.contains(".route(\"/v1/bulk/catalogs\",post(post_catalog))"));
    assert!(
        flat.contains(".route(\"/v1/bulk/{publisher}/{dataset}/shards/{root}\",put(put_shard),)")
    );
    assert_eq!(block_args("@bulk_upload", "method"), ["POST", "PUT"]);
    assert_eq!(block_args("@bulk_upload", "path"), ["/v1/bulk/*"]);
    let cap = block_args("handle @bulk_upload", "max_size")[0];
    let mib: u64 = cap
        .strip_suffix("MiB")
        .and_then(|n| n.parse().ok())
        .expect("MiB");
    assert!(mib << 20 > onyx_bulk::shard::MAX_SHARD_BYTES);
    assert!((mib << 20) as usize > onyx_api::bulk_serve::MAX_MANIFEST_BODY);
    assert!((mib << 20) as usize > onyx_api::bulk_serve::MAX_CATALOG_BODY);
    assert!(
        secs(block_args("handle @bulk_upload", "response_header_timeout")[0])
            >= onyx_api::bulk_serve::UPLOAD_TIMEOUT.as_secs()
    );
    assert_eq!(
        block_args("handle @bulk_upload", "reverse_proxy"),
        block_args("handle @api", "reverse_proxy")
    );
    let app = include_str!("../src/app.rs");
    assert!(app.contains("router_with(state, extra).merge(bulk_uploads)"));
}

/// The hosted node's config (deploy/caddy/onyx-web.Caddyfile).
const WEB_CADDYFILE: &str = include_str!("../../../deploy/caddy/onyx-web.Caddyfile");

/// THREATS TLS-9 (as TLS-3 for deploy/caddy/Caddyfile): the hosted file's port 80 is an
/// explicit `http://` block for every site name that only redirects, so it takes the global
/// `servers` options (timeouts, header cap, HTTP/1.1 only); Caddy's automatic redirect server
/// takes none of them.
#[test]
fn tls_9_the_hosted_port_80_is_an_explicit_redirect_block() {
    let ls: Vec<&str> = WEB_CADDYFILE
        .lines()
        .map(|l| l.split('#').next().unwrap_or("").trim())
        .filter(|l| !l.is_empty())
        .collect();
    let i = ls
        .iter()
        .position(|l| {
            *l == "http://onyx.cryptagraph.com, http://cryptagraph.com, http://www.cryptagraph.com {"
        })
        .expect("an explicit http:// block for every site name");
    assert_eq!(
        &ls[i + 1..i + 10],
        &[
            "header {",
            "-Server",
            "Location https://{host}{uri}",
            "}",
            "respond 308 {",
            "close",
            "}",
            "}",
            "http:// {",
        ],
        "port 80 only redirects, closes, and sends no Server header; any other name is closed"
    );
    assert_eq!(
        &ls[i + 10..i + 13],
        &["header -Server", "abort", "}"],
        "port 80 answers nothing for any other name"
    );
    // One `servers` block for every listener: one bound to an address would leave port 80
    // without the options (review of TLS-9).
    let servers: Vec<&&str> = ls.iter().filter(|l| l.starts_with("servers")).collect();
    assert_eq!(
        servers,
        vec![&"servers {"],
        "one address-less servers block"
    );
    // Every https site name has its http:// twin in that block.
    for site in [
        "onyx.cryptagraph.com {",
        "cryptagraph.com, www.cryptagraph.com {",
    ] {
        assert!(ls.contains(&site), "site {site}");
    }
    // The global options the redirect block now takes.
    for opt in ["read_header 10s", "max_header_size 32KiB", "protocols h1"] {
        assert!(ls.contains(&opt), "global option {opt}");
    }
}

/// THREATS SCALE-1 (and NS17-8): of the API, only the bulk answers are
/// compressed, and they send no ETag, so a compressed answer never breaks a
/// 304; the site's files are the only other `encode`.
#[test]
fn scale_1_only_bulk_answers_are_compressed_in_the_api() {
    let ls: Vec<&str> = WEB_CADDYFILE
        .lines()
        .map(|l| l.split('#').next().unwrap_or("").trim())
        .filter(|l| !l.is_empty())
        .collect();
    assert!(
        ls.contains(&"@bulk_json path /v1/bulk /v1/bulk/*"),
        "the bulk matcher names exactly the bulk read routes"
    );
    let encodes: Vec<usize> = (0..ls.len())
        .filter(|i| ls[*i].split_whitespace().next() == Some("encode"))
        .collect();
    assert_eq!(
        encodes.len(),
        2,
        "two encode lines: the bulk answers and the site"
    );
    let bulk = encodes
        .iter()
        .filter(|i| ls[**i] == "encode @bulk_json zstd gzip")
        .count();
    assert_eq!(bulk, 1, "one encode for the bulk answers");
    let site = encodes
        .iter()
        .find(|i| ls[**i] == "encode zstd gzip")
        .expect("the site's encode");
    assert_eq!(
        ls.get(site + 1).copied(),
        Some("root * /srv/onyx/current"),
        "the unmatched encode is the static site's"
    );
    for etag in ["header::ETAG", "\"etag\"", "\"ETag\""] {
        assert!(
            !API_BULK.contains(etag),
            "bulk answers send no ETag ({etag} in bulk_serve.rs): compressing them would break 304s"
        );
    }
}

/// THREATS USE-5, review USE-R1 M2: no route gives the usage counts out.
/// The node and the API crate name no `/v1/usage` path and the counting
/// code mounts no route at all; it is in no router, not in the spec, and no
/// path pattern of either shipped Caddyfile covers it (both files end
/// `/v1/` with a 404), so one added later is not proxied either.
#[test]
fn no_usage_route_exists_and_none_could_be_proxied() {
    for (name, src) in [
        ("onyx-node usage.rs", NODE_USAGE),
        ("onyx-node app.rs", NODE_APP),
        ("onyx-api usage.rs", API_USAGE),
        ("onyx-api lib.rs", API_LIB),
        ("onyx-api bulk_serve.rs", API_BULK),
    ] {
        // A doc comment may say the route does not exist; code may not name it.
        for line in src.lines().map(str::trim) {
            if line.starts_with("//") {
                continue;
            }
            assert!(!line.contains("/v1/usage"), "{name} names the path: {line}");
        }
    }
    for (name, src) in [
        ("onyx-node usage.rs", NODE_USAGE),
        ("onyx-api usage.rs", API_USAGE),
    ] {
        assert!(!src.contains(".route("), "{name} mounts a route");
        assert!(
            !src.contains("ConnectInfo"),
            "{name} reads the peer address"
        );
        assert!(
            !src.contains("HeaderMap") && !src.contains(".headers()"),
            "{name} reads headers"
        );
    }
    assert!(
        api_routes().iter().all(|r| !r.contains("usage")),
        "no usage route in the public router"
    );
    let spec = include_str!("../../../docs/api/openapi.json");
    assert!(
        !spec.contains("/v1/usage"),
        "not a public route: not in the spec"
    );
    for (name, file) in [
        ("Caddyfile", CADDYFILE),
        ("onyx-web.Caddyfile", WEB_CADDYFILE),
    ] {
        let mut patterns = 0;
        for line in file
            .lines()
            .map(|l| l.split('#').next().unwrap_or("").trim())
        {
            let mut words = line.split_whitespace();
            // `path a b c`, `@name path a b c` and `handle /x/* {` name what is matched.
            let pats: Vec<&str> = match words.next() {
                Some("path") => words.collect(),
                Some(w) if w.starts_with('@') && words.next() == Some("path") => words.collect(),
                Some("handle" | "handle_path" | "route" | "reverse_proxy" | "rewrite" | "uri") => {
                    words.filter(|w| w.starts_with('/')).collect()
                }
                _ => continue,
            };
            for p in pats {
                patterns += 1;
                // The one catch-all under /v1/ answers 404 itself.
                if p == "/v1/*" {
                    continue;
                }
                let covers = match p.strip_suffix('*') {
                    Some(prefix) => "/v1/usage".starts_with(prefix),
                    None => p == "/v1/usage",
                };
                assert!(!covers, "{name}: {p} would proxy /v1/usage");
            }
        }
        assert!(patterns >= 3, "{name}: found only {patterns} path patterns");
    }
    // The site's file: anything else under /v1 is a 404 from the proxy.
    let web: Vec<&str> = WEB_CADDYFILE.lines().map(str::trim).collect();
    let at = web
        .iter()
        .position(|l| *l == "handle /v1/* {")
        .expect("the /v1 catch-all");
    assert_eq!(web[at + 1], "respond \"not found\" 404");
    assert_eq!(
        WEB_CADDYFILE.matches("handle /v1/* {").count(),
        1,
        "one catch-all"
    );
    // The API's own file proxies nothing outside its three matchers.
    assert!(lines().contains(&"respond \"not found\" 404"));
}

/// The sandbox for the distribution's `caddy.service` on the hosted server (THREATS HOST-CADDY-1,
/// READINESS A39): the stock unit rated 8.8 "EXPOSED" in `systemd-analyze security`. Caddy is the
/// one process that faces the internet, so it writes only its certificate store, keeps only the
/// capability to bind ports 80 and 443, and cannot gain privileges.
const CADDY_DROPIN: &str =
    include_str!("../../../deploy/systemd/caddy.service.d/onyx-hardening.conf");
const DEPLOY_API: &str = include_str!("../../../scripts/deploy-api.sh");

#[test]
fn host_caddy_1_the_proxy_runs_in_a_sandbox() {
    let set: Vec<&str> = CADDY_DROPIN
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    assert_eq!(set.first(), Some(&"[Service]"), "a [Service] drop-in");
    for want in [
        "NoNewPrivileges=yes",
        "ProtectSystem=strict",
        "ProtectHome=yes",
        "PrivateTmp=yes",
        "PrivateDevices=yes",
        "ProtectKernelTunables=yes",
        "ProtectKernelModules=yes",
        "ProtectControlGroups=yes",
        "RestrictNamespaces=yes",
        "RestrictSUIDSGID=yes",
        "MemoryDenyWriteExecute=yes",
        "SystemCallFilter=@system-service",
        "SystemCallFilter=~@privileged",
        "CapabilityBoundingSet=CAP_NET_BIND_SERVICE",
        "AmbientCapabilities=CAP_NET_BIND_SERVICE",
        "IPAddressDeny=169.254.0.0/16 fe80::/10",
    ] {
        assert!(set.contains(&want), "{want} missing from the Caddy sandbox");
    }
    let rw: Vec<&str> = set
        .iter()
        .copied()
        .filter(|l| l.starts_with("ReadWritePaths="))
        .collect();
    assert_eq!(
        rw,
        ["ReadWritePaths=/var/lib/caddy"],
        "only the certificate store"
    );
    // The deploy ships it and takes it out again when Caddy does not serve with it.
    assert!(DEPLOY_API.contains("deploy/systemd/caddy.service.d/onyx-hardening.conf"));
    assert!(DEPLOY_API.contains("caddy did not serve with its sandbox: removing the drop-in"));
}
