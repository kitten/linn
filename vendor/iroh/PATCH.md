# Single-relay selection and idle health checks

Sources are the published iroh 1.4.1 crate (MIT OR Apache-2.0), SHA-256
`e3689cab508af9bcef7816c1201b403595ec6aa20e7d15e1f9683bb4be4a5b17`.
MIT and Apache license files come from the upstream `v1.4.1` tag; the crate's
inherited BSD notice is retained too.

`src/net_report.rs` selects the sole configured relay when HTTPS probes are
explicitly disabled. There is no latency ranking to perform in this case.
The existing relay actor connects, authenticates, reports connection failures,
reconnects and checks health. No latency or successful connection is
fabricated. Empty and multi-relay maps, and HTTPS-probe-enabled selection, retain
upstream behavior.

`src/socket/transports/relay/actor.rs` sends idle health pings every 30 seconds,
with a fixed 15-second periodic Pong deadline. Received relay messages still
postpone the idle timer. Immediate network-change checks retain the upstream
RTT-based deadline. The write-stall timeout remains 15 seconds, independently
of the heartbeat interval. A network-change ping resets the idle timer so an
immediately due periodic check cannot replace its adaptive deadline.

Repeated connection failures back off from one second to a nominal 60 seconds,
with upstream additive jitter (up to two minutes at the cap). Queued outbound
relay datagrams, including a full send queue, and network-change checks wake the
wait after its one-second minimum pause. Wakeups coalesce without resetting the
exponential schedule. Priority route queries remain responsive, cancellation
stops the wait, and inactive non-home relays retire. A dropped established
connection still gets an immediate first reconnect. Healthy connections stay open.
`src/socket.rs` forwards explicit and detected network-change checks to the relay,
including minor changes, so recovery can interrupt idle backoff.
Manual sync calls `Endpoint::check_relay` for the same adaptive ping or
retry wake without the interface refresh or address checks of an actual
network change. The signal is best effort and nonblocking, and it cannot
replace an outstanding Ping or extend its deadline.

Linn configures `NetReportConfig::minimal()` and a single `RelayConfig` with
`quic: None`: its Worker has no QUIC address-discovery listener. Direct peer IP
transports remain enabled. The native relay interoperability gate checks startup,
idle continuity and data exchange without HTTP probes. Workspace checks exclude
this dependency's own tests, as with the existing vendored dependencies.

Remove the corresponding changes when an adopted upstream version supplies
equivalent behavior. See LLP 0008 for the product contract.
