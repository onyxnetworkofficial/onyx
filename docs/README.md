# Documentation

## Start here

| Question | Read |
|---|---|
| What is Onyx, and how do I run it? | [README.md](../README.md) |
| What changed last, what is next? | [STATUS.md](../STATUS.md) |
| How does a part work, exactly? | [spec/](spec/) (one file per part) |
| Why was it built this way? | [DECISIONS.md](../DECISIONS.md) and [adr/](adr/) |
| What can go wrong, and what stops it? | [THREATS.md](../THREATS.md) |
| How do I run or deploy a node? | [ops/README.md](ops/README.md) |
| Which routes does the API have? | [api/openapi.json](api/openapi.json) |

## Which tracker holds what

| Tracker | Holds | Ids |
|---|---|---|
| [PLAN.md](../PLAN.md) | The protocol milestones and their checklists | M1-M8 |
| [ROADMAP.md](../ROADMAP.md) | Every phase after the milestones, with a progress log and "Needs the project owner" | A1, B2, C10, D30, L1, S3, ... |
| [PRODUCT-PLAN.md](../PRODUCT-PLAN.md) | The contributor-first product: intake, review, feeds, browsing, markets UI | U1-U6 |
| [pre-public-loop.md](pre-public-loop.md) | The coding loop before the repository goes public | PP1-PP7 |
| [north-star-loop.md](north-star-loop.md) | The coding loop after the hosted API went live | NL0-NL5 |
| the private partner notes (not published) (private partner notes, not published) | Partner call decisions, a partner's questions and the work they created | C1-C12, Q1-Q12, T1-T14 |
| [website-plan.md](website-plan.md) | The website rounds | W1-W12 |
| [TRACKER.md](TRACKER.md) | The vision, ideas and the decision log | N1-N10 |

## Everything here

<!-- generated:docs (scripts/check-readme.py --write) -->
| Path | What |
|---|---|
| [`NORTH-STAR.md`](NORTH-STAR.md) | The north star: what the partners asked for, what makes Onyx new, and the build list |
| [`READINESS.md`](READINESS.md) | What stands before a public beta, outside publishers and real money |
| [`STORAGE-NETWORK.md`](STORAGE-NETWORK.md) | The storage network: how Onyx keeps hundreds of terabytes from many publishers on bonded storage nodes (the roadmap master document, ADR-0060) |
| [`TRACKER.md`](TRACKER.md) | The vision, every idea, and the decision log |
| [`adr/`](adr/) | Architecture decision records, one per decision (index: DECISIONS.md) |
| [`agents.md`](agents.md) | Connect an AI agent: find, read, propose and check Onyx data over MCP (NL21) |
| [`api/`](api/) | The API description (OpenAPI 3.1), checked against the code |
| [`audit/`](audit/) | Dated audit and review reports |
| [`check-a-proof.md`](check-a-proof.md) | Check a proof on macOS, Windows or Linux with the ready-made onyx-check: download, SHA-256, first start, the command |
| [`contributor-loop.md`](contributor-loop.md) | The contributor loop (CL1-CL10): easy data contribution, one system for users |
| [`desktop-app.md`](desktop-app.md) | The Onyx desktop app: download, install (unsigned-installer steps), use, what stays on your computer (CL10) |
| [`hardening-plan.md`](hardening-plan.md) | Phase H (hardening before a main network): the order of work and what only the owner decides |
| [`join.md`](join.md) | Join a round as an independent observer: the join kit, from key to sealed reveal (NL16) |
| [`north-star-loop.md`](north-star-loop.md) | The north star work loop (NL0-NL5): items, results, log |
| [`ops/`](ops/) | Running Onyx: configuration, deployment, rehearsals, runbooks, launch checklist |
| [`pre-public-loop.md`](pre-public-loop.md) | The pre-public work loop (PP1-PP7): items, results, log |
| [`releases/`](releases/) | Notes of each test-network release: what is new, the downloads, how to check SHA256SUMS |
| [`research/`](research/) | Research notes behind a decision |
| [`sectors/`](sectors/) | How each sector (crypto, equities, macro, commodities, prediction markets) maps onto Onyx |
| [`spec/`](spec/) | The protocol specification, one file per part |
| [`website-plan.md`](website-plan.md) | The website plan and its W-numbered rounds |
<!-- /generated:docs -->
