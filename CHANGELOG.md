
### 2.0.0 ###
* **DNP3 now runs on `no_std` platforms, without Tokio. Outstations support multi-drop, and every language has a new API.**
* :bell: Most programs need changes to move to 2.0. [Migrating from 1.x](https://docs.stepfunc.io/dnp3/2.0.0/guide/docs/migration) is organized by language, and starts with what can change without a build error. See [#1247](https://github.com/stepfunc/dnp3/pull/1247).
* :bell: Masters and outstations are set up in a new way: builders in Rust, static `create_*` and `start_*` methods in the bindings, transports as types of their own, and configurations with setters. An endpoint's host and port are separate, and the `hostname` that a `ClientConnectionHandler` gets no longer has the port. TLS configurations are named after what they trust. See [#941](https://github.com/stepfunc/dnp3/pull/941), [#942](https://github.com/stepfunc/dnp3/pull/942), [#943](https://github.com/stepfunc/dnp3/pull/943), [#944](https://github.com/stepfunc/dnp3/pull/944), [#1261](https://github.com/stepfunc/dnp3/pull/1261), [#1263](https://github.com/stepfunc/dnp3/pull/1263), [#1264](https://github.com/stepfunc/dnp3/pull/1264) and [#1267](https://github.com/stepfunc/dnp3/pull/1267).
* :bell: Every channel starts disabled, on every transport: call `enable`. `enable`, `disable` and `shutdown` return at once and can't fail. See [#914](https://github.com/stepfunc/dnp3/pull/914) and [#989](https://github.com/stepfunc/dnp3/pull/989).
* :bell: Unsolicited responses, broadcasts and ASSIGN_CLASS are off by default. In Rust, device attribute writes are also off, and a master checks the link after 60 seconds of inactivity. See [#945](https://github.com/stepfunc/dnp3/pull/945).
* :bell: Application callbacks are grouped into `OutstationApplication` and `MasterApplication`. The bindings keep a separate `ReadHandler`. In Rust, callbacks that can wait are `async fn`s, `MaybeAsync` is gone, and handlers and listeners are passed by value. See [#946](https://github.com/stepfunc/dnp3/pull/946), [#947](https://github.com/stepfunc/dnp3/pull/947), [#1002](https://github.com/stepfunc/dnp3/pull/1002), [#1003](https://github.com/stepfunc/dnp3/pull/1003) and [#1239](https://github.com/stepfunc/dnp3/pull/1239).
* :bell: The event buffer has a maximum for each event class, instead of for each type. Set each class to the sum of the old maximums of the types that have points in it. See [#993](https://github.com/stepfunc/dnp3/pull/993).
* :bell: The outstation refuses a control whose status in the request isn't 0, and a CROB with the obsolete queue bit or an undefined operation type, without calling the application. See [#1175](https://github.com/stepfunc/dnp3/pull/1175), [#1180](https://github.com/stepfunc/dnp3/pull/1180) and [#1181](https://github.com/stepfunc/dnp3/pull/1181).
* :bell: The outstation admits a READ, ASSIGN_CLASS or freeze by a fixed work budget, whatever the size of its database. A READ of more than 16 headers that name all objects is refused. `max_read_selection` counts every header the outstation supports. See [#1017](https://github.com/stepfunc/dnp3/pull/1017), [#1129](https://github.com/stepfunc/dnp3/pull/1129) and [#1131](https://github.com/stepfunc/dnp3/pull/1131).
* :bell: C and C++ completion callbacks can run on the channel's task. A Java request returns a `CompletableFuture` instead of a `CompletionStage`, and completes it on the common pool, not on the library's thread. A full channel queue (16 by default) refuses asynchronous requests and poll demands at once. See [#934](https://github.com/stepfunc/dnp3/pull/934), [#1190](https://github.com/stepfunc/dnp3/pull/1190), [#1231](https://github.com/stepfunc/dnp3/pull/1231) and [#1259](https://github.com/stepfunc/dnp3/pull/1259).
* :bell: The .NET bindings need .NET 8, and the Java bindings Java 17. Prebuilt bindings are no longer shipped for Linux x86, Linux ARMv7hf, Linux ARMv6 soft float or macOS x64. On ARMv7, use the ARMv6hf library. See [#931](https://github.com/stepfunc/dnp3/pull/931), [#937](https://github.com/stepfunc/dnp3/pull/937) and [#1119](https://github.com/stepfunc/dnp3/pull/1119).
* :bell: The minimum supported Rust version is now 1.100. TLS uses aws-lc-rs in place of ring, as the prebuilt bindings already did. The features `tls-aws-lc`, `serialization` and `unstable` are gone, and so is the dependency on chrono. See [#894](https://github.com/stepfunc/dnp3/pull/894), [#897](https://github.com/stepfunc/dnp3/pull/897), [#940](https://github.com/stepfunc/dnp3/pull/940), [#1112](https://github.com/stepfunc/dnp3/pull/1112) and [#1115](https://github.com/stepfunc/dnp3/pull/1115).
* :bell: In the bindings, RFC 3339 log timestamps have microseconds and end in `Z`, as in `2026-11-18T09:22:01.123456Z`, instead of nanoseconds and `+00:00`. See [#1257](https://github.com/stepfunc/dnp3/issues/1257).
* :shield: A write that a peer stalls ends the session after 30 seconds, by default, so a peer that stops reading can't hold a channel. See [#989](https://github.com/stepfunc/dnp3/pull/989).
* :shield: A peer that stalls a TLS handshake no longer holds up other connections. A server runs at most 16 handshakes at once by default, and a master server identifies at most 128 connections. See [#1074](https://github.com/stepfunc/dnp3/pull/1074).
* :shield: TLS sessions aren't resumed, so the peer's certificate is checked on every connection. A peer could keep reconnecting by resuming its session after its certificate expired. See [#1266](https://github.com/stepfunc/dnp3/pull/1266).
* :shield: An exception in a C++, C# or Java callback is printed, and the callback's fallback is used. It no longer ends the process. See [#931](https://github.com/stepfunc/dnp3/pull/931).
* :star: You can now run DNP3 on `no_std` platforms, without Tokio. The new `dnp3-core` crate is the complete master and outstation, and needs only a memory allocator. You provide the I/O, so it works with other async executors too. Its `master` and `outstation` features let a small device build only the role it uses, it can leave out device attributes, file transfer, and an outstation's double-bit binary inputs and frozen counters, and its `blocking` feature makes the callbacks plain functions, for a program without an async executor. See [its documentation](https://docs.stepfunc.io/dnp3/2.0.0/rust/dnp3_core/) and [#979](https://github.com/stepfunc/dnp3/pull/979).
* :star: Several outstations can share one channel, such as a serial line, each with its own address, database and callbacks. See [#997](https://github.com/stepfunc/dnp3/pull/997) and [#1001](https://github.com/stepfunc/dnp3/pull/1001).
* :star: The library supports subset Level 4, except for a WRITE of the outstation's maximum fragment size, which it refuses by design. New: READs of the outstation's internal indications and time, and of attributes over a range of sets. See [#1123](https://github.com/stepfunc/dnp3/pull/1123), [#1124](https://github.com/stepfunc/dnp3/pull/1124), [#1126](https://github.com/stepfunc/dnp3/pull/1126) and [#1127](https://github.com/stepfunc/dnp3/pull/1127).
* :star: An outstation can hold unsolicited events for a time, or until a number of them are queued, to send them together. See [#1005](https://github.com/stepfunc/dnp3/pull/1005).
* :star: A TCP or TLS client can log its failed attempts to connect at the DEBUG level, so a long outage doesn't fill the log. See [#1278](https://github.com/stepfunc/dnp3/pull/1278).
* :bug: The bindings report the owner and group permissions of a file correctly. See [#1178](https://github.com/stepfunc/dnp3/pull/1178).
* :bug: Many small conformance corrections. See [#992](https://github.com/stepfunc/dnp3/pull/992), [#1040](https://github.com/stepfunc/dnp3/pull/1040), [#1041](https://github.com/stepfunc/dnp3/pull/1041), [#1042](https://github.com/stepfunc/dnp3/pull/1042), [#1050](https://github.com/stepfunc/dnp3/pull/1050), [#1051](https://github.com/stepfunc/dnp3/pull/1051), [#1053](https://github.com/stepfunc/dnp3/pull/1053), [#1065](https://github.com/stepfunc/dnp3/pull/1065), [#1066](https://github.com/stepfunc/dnp3/pull/1066), [#1105](https://github.com/stepfunc/dnp3/pull/1105), [#1132](https://github.com/stepfunc/dnp3/pull/1132), [#1133](https://github.com/stepfunc/dnp3/pull/1133), [#1161](https://github.com/stepfunc/dnp3/pull/1161), [#1162](https://github.com/stepfunc/dnp3/pull/1162), [#1182](https://github.com/stepfunc/dnp3/pull/1182), [#1219](https://github.com/stepfunc/dnp3/pull/1219), [#1221](https://github.com/stepfunc/dnp3/pull/1221) and [#1286](https://github.com/stepfunc/dnp3/pull/1286).
* :wrench: The outstation's event buffer stays fast when it holds many events: an insert into a full class no longer slows down as the buffer fills. Each event takes less memory. See [#1287](https://github.com/stepfunc/dnp3/pull/1287).
* :wrench: The outstation's points take less memory, and updates of contiguous points are faster. Add points in increasing order of index, and remove them in decreasing order: tens of thousands in another order can now take seconds. See [#1289](https://github.com/stepfunc/dnp3/pull/1289).
* :wrench: The master's associations take less memory. See [#1292](https://github.com/stepfunc/dnp3/pull/1292).
* :wrench: The outstation's points and buffered events take less memory, because times are stored in fewer bytes. See [#1296](https://github.com/stepfunc/dnp3/pull/1296).
* :wrench: The outstation's octet string points take memory for the length of their values, instead of 255 bytes for each of three copies. Creating an `OctetString` now allocates. See [#1299](https://github.com/stepfunc/dnp3/pull/1299).

### 1.8.0 ###
* :rotating_light: **Security advisory:** A specially crafted request can panic the outstation, stopping it until the application recreates it. Every earlier release is affected. See [GHSA-9f93-5j9q-v692](https://github.com/stepfunc/dnp3/security/advisories/GHSA-9f93-5j9q-v692).
* :shield: **Hardened against panics.** Lints deny common sources of panics throughout the core library, and CI now **proves** that important parts of it can't panic for any input.
* :bell: **License update.** The license now prohibits using the library to build or test other implementations of the protocol, including by mining it with AI tools or using it as an oracle, and reserves AI training. See [#712](https://github.com/stepfunc/dnp3/pull/712).
* :bell: **The minimum supported Rust version is now 1.88.** See [#502](https://github.com/stepfunc/dnp3/pull/502).
* :bell: Binary output status points default to g10v2 instead of g10v1, in Rust and in the bindings. See [#853](https://github.com/stepfunc/dnp3/pull/853).
* :bell: `RetryStrategy` raises a delay of zero to 1 ms and swaps a reversed minimum and maximum. See [#570](https://github.com/stepfunc/dnp3/pull/570).
* :bell: Defining a string device attribute longer than 255 bytes fails with the new `AttrDefError::BadValue`. See [#567](https://github.com/stepfunc/dnp3/pull/567).
* :bell: Deprecate `WriteError::IinError`, `TimeSyncError::IinError`, `TimeSyncError::SystemTimeNotUnix`, `CommandResponseError::Request` and `ObjectParseError::UnsupportedQualifierCode`, which are never returned. They will be removed in 2.0. See [#556](https://github.com/stepfunc/dnp3/pull/556).
* :bell: Tasks whose response objects can't be parsed fail with `MalformedResponse`. See [#696](https://github.com/stepfunc/dnp3/pull/696) and [#702](https://github.com/stepfunc/dnp3/pull/702).
* :bell: Outstations answer a read of a point type that has no points with IIN2.1, and a range read that includes missing points with IIN2.2 while still returning the points that exist, as the standard requires. Masters that poll types or ranges the outstation doesn't have will see these errors where they saw none before. See [#487](https://github.com/stepfunc/dnp3/pull/487).
* :bell: Outstations report a counter, frozen counter or analog input that isn't simply ONLINE in a variation with flags, even when the master asked for one without, so a response can mix the two. See [#484](https://github.com/stepfunc/dnp3/pull/484).
* :bell: Outstations report events recorded without time in variations without time, and binary and double-bit input events recorded while unsynchronized with relative time. See [#744](https://github.com/stepfunc/dnp3/pull/744) and [#646](https://github.com/stepfunc/dnp3/pull/646).
* :bell: Analog values: adding a point with a NaN or negative deadband fails, and NaN values, deadbands and commands are handled as the standard requires. See [#551](https://github.com/stepfunc/dnp3/pull/551), [#649](https://github.com/stepfunc/dnp3/pull/649), [#650](https://github.com/stepfunc/dnp3/pull/650), [#651](https://github.com/stepfunc/dnp3/pull/651) and [#652](https://github.com/stepfunc/dnp3/pull/652).
* :bell: The master processes responses that set IIN2 error bits instead of discarding them, and no longer confirms unsolicited responses it can't parse. See [#536](https://github.com/stepfunc/dnp3/pull/536), [#554](https://github.com/stepfunc/dnp3/pull/554) and [#598](https://github.com/stepfunc/dnp3/pull/598).
* :bell: The master confirms the response to any request when the outstation asks for a confirmation. See [#689](https://github.com/stepfunc/dnp3/pull/689).
* :bell: The master's automatic time sync runs before the integrity scan at startup and after a restart. See [#708](https://github.com/stepfunc/dnp3/pull/708).
* :bell: File and directory reads that end early send one CLOSE, and fail with the cause. See [#621](https://github.com/stepfunc/dnp3/pull/621) and [#626](https://github.com/stepfunc/dnp3/pull/626).
* :bell: Expected traffic, such as frames for other outstations and repeated segments, is logged at debug instead of warn. See [#685](https://github.com/stepfunc/dnp3/pull/685).
* :bell: Many small conformance corrections. See [#508](https://github.com/stepfunc/dnp3/pull/508), [#522](https://github.com/stepfunc/dnp3/pull/522), [#541](https://github.com/stepfunc/dnp3/pull/541), [#633](https://github.com/stepfunc/dnp3/pull/633), [#529](https://github.com/stepfunc/dnp3/pull/529), [#525](https://github.com/stepfunc/dnp3/pull/525), [#560](https://github.com/stepfunc/dnp3/pull/560), [#561](https://github.com/stepfunc/dnp3/pull/561), [#691](https://github.com/stepfunc/dnp3/pull/691), [#625](https://github.com/stepfunc/dnp3/pull/625), [#573](https://github.com/stepfunc/dnp3/pull/573), [#749](https://github.com/stepfunc/dnp3/pull/749), [#501](https://github.com/stepfunc/dnp3/issues/501), [#530](https://github.com/stepfunc/dnp3/pull/530) and [#648](https://github.com/stepfunc/dnp3/pull/648).
* :shield: Time out TLS handshakes after 5 seconds, in the outstation server and in TLS clients, so a peer that stalls a handshake can't hold up other connections or retries. See [#532](https://github.com/stepfunc/dnp3/pull/532) and [#533](https://github.com/stepfunc/dnp3/pull/533).
* :shield: Keep TCP servers accepting connections after an accept error, such as running out of file descriptors. See [#638](https://github.com/stepfunc/dnp3/pull/638).
* :shield: Keep UDP masters and outstations running after unexpected or undeliverable datagrams. See [#544](https://github.com/stepfunc/dnp3/pull/544), [#637](https://github.com/stepfunc/dnp3/pull/637), [#699](https://github.com/stepfunc/dnp3/pull/699), [#510](https://github.com/stepfunc/dnp3/pull/510) and [#524](https://github.com/stepfunc/dnp3/pull/524).
* :shield: Budget the work an outstation spends on a READ or an ASSIGN_CLASS, scaled to the size of its database, so that a request repeating headers that name every point or event is answered with IIN2.2 instead of consuming the CPU. See [#855](https://github.com/stepfunc/dnp3/pull/855).
* :shield: Leave file AUTHENTICATE passwords and auth keys out of decode logging and `Debug` output. See [#520](https://github.com/stepfunc/dnp3/pull/520).
* :shield: Each file attached to a GitHub release has a build provenance attestation that `gh attestation verify` checks, and the jars on Maven Central are signed with a new key, `DFD7 6A43 C349 DBF5 46AB 9033 C6FB 909E 94CB 1619`. See [#879](https://github.com/stepfunc/dnp3/pull/879).
* :star: The outstation processes ASSIGN_CLASS (function code 22), which subset level 3 requires, by default. `OutstationApplication::support_assign_class` turns it off, and new callbacks report each accepted request so the application can persist it. See [#856](https://github.com/stepfunc/dnp3/pull/856).
* :star: Add master support for `DIRECT_OPERATE_NO_ACK` (function code 0x06) in Rust and all bindings. See [#466](https://github.com/stepfunc/dnp3/pull/466).
* :star: The bindings' `ReadHandler` receives analog input deadbands (group 34). See [#854](https://github.com/stepfunc/dnp3/pull/854).
* :star: Every public type implements `Debug`, `dnp3::link` exports its error types, and master task errors gain `unsupported_response`, `unsupported_or_bad_response` and `SystemTimeNotAvailable`. See [#519](https://github.com/stepfunc/dnp3/pull/519), [#539](https://github.com/stepfunc/dnp3/pull/539), [#653](https://github.com/stepfunc/dnp3/pull/653) and [#753](https://github.com/stepfunc/dnp3/pull/753).
* :bug: Fix the outstation losing the events of an unsolicited response that was never confirmed. See [#546](https://github.com/stepfunc/dnp3/pull/546).
* :bug: Fix an outstation READ including events of a class it didn't ask for. See [#634](https://github.com/stepfunc/dnp3/pull/634).
* :bug: Flush TLS writes so the last frame isn't left buffered when the socket is under backpressure. Affects masters and outstations. See [#462](https://github.com/stepfunc/dnp3/pull/462).
* :bug: Fix a double free in the bindings when an outstation server fails to bind, for example because the port is already in use. See [#469](https://github.com/stepfunc/dnp3/pull/469).
* :bug: Other outstation fixes. See [#852](https://github.com/stepfunc/dnp3/pull/852), [#504](https://github.com/stepfunc/dnp3/pull/504), [#513](https://github.com/stepfunc/dnp3/pull/513), [#619](https://github.com/stepfunc/dnp3/pull/619), [#644](https://github.com/stepfunc/dnp3/pull/644), [#697](https://github.com/stepfunc/dnp3/pull/697) and [#545](https://github.com/stepfunc/dnp3/pull/545).
* :bug: Master fixes in file transfer, device attributes, commands, channels shared by several outstations, automatic tasks and keep-alives, and parsing. See [#547](https://github.com/stepfunc/dnp3/pull/547), [#631](https://github.com/stepfunc/dnp3/pull/631), [#548](https://github.com/stepfunc/dnp3/pull/548), [#517](https://github.com/stepfunc/dnp3/pull/517), [#728](https://github.com/stepfunc/dnp3/pull/728), [#500](https://github.com/stepfunc/dnp3/pull/500), [#565](https://github.com/stepfunc/dnp3/pull/565), [#613](https://github.com/stepfunc/dnp3/pull/613), [#636](https://github.com/stepfunc/dnp3/pull/636), [#553](https://github.com/stepfunc/dnp3/pull/553), [#614](https://github.com/stepfunc/dnp3/pull/614), [#620](https://github.com/stepfunc/dnp3/pull/620), [#552](https://github.com/stepfunc/dnp3/pull/552), [#632](https://github.com/stepfunc/dnp3/pull/632), [#647](https://github.com/stepfunc/dnp3/pull/647), [#708](https://github.com/stepfunc/dnp3/pull/708), [#791](https://github.com/stepfunc/dnp3/pull/791) and [#593](https://github.com/stepfunc/dnp3/pull/593).
* :bug: Link and transport layer fixes. See [#586](https://github.com/stepfunc/dnp3/pull/586), [#550](https://github.com/stepfunc/dnp3/pull/550), [#658](https://github.com/stepfunc/dnp3/pull/658), [#635](https://github.com/stepfunc/dnp3/pull/635) and [#645](https://github.com/stepfunc/dnp3/pull/645).
* :wrench: The prebuilt libraries for the C/C++, .NET and Java bindings are about 20% smaller and faster. See [#798](https://github.com/stepfunc/dnp3/pull/798) and [#799](https://github.com/stepfunc/dnp3/pull/799).
* :wrench: The prebuilt bindings use AWS-LC for TLS on every platform. The musl and 32-bit ARM Linux libraries switch from *ring*, which adds post-quantum key exchange and makes them 0.7 to 2.2 MB larger. See [#861](https://github.com/stepfunc/dnp3/pull/861).
* :book: Consistent variation descriptions in logging and the bindings' docs, and a guide page on the master's automatic tasks and scheduling. See [#781](https://github.com/stepfunc/dnp3/pull/781), [#787](https://github.com/stepfunc/dnp3/pull/787) and [#700](https://github.com/stepfunc/dnp3/pull/700).

### 1.7.0 ###
* :star: Add outstation `ConnectionManager` for fine-grained control of TCP and TLS client connections, including dynamic endpoint selection, custom retry logic, and per-connection master address override. See [#381](https://github.com/stepfunc/dnp3/pull/381), [#406](https://github.com/stepfunc/dnp3/pull/406).
* :star: Add `DirectWriteAbsTime` time sync procedure for outstations that don't properly implement IEEE-1815 time sync. See [#403](https://github.com/stepfunc/dnp3/pull/403).
* :star: Add optional support for parsing and transmission of zero-length octet strings via global setting. See [#379](https://github.com/stepfunc/dnp3/pull/379).
* :star: Add optional support for AWS libcrypto (aws-lc-rs) as TLS backend. See [#378](https://github.com/stepfunc/dnp3/pull/378).
* :star: Make OctetString constructor public in Java bindings. See [#402](https://github.com/stepfunc/dnp3/pull/402).
* :star: Make HeaderInfo constructor public for mockability in tests. See [#404](https://github.com/stepfunc/dnp3/pull/404).
* :star: Add `Database::discard_unselected_events()` to drop undelivered events of selected classes on demand. Opt-in and lossy by design. See [#427](https://github.com/stepfunc/dnp3/issues/427).
* :star: Add non-spawning master and outstation task APIs behind the semver-exempt `unstable` feature, for applications that don't want the library calling `tokio::spawn` internally. See [#433](https://github.com/stepfunc/dnp3/pull/433).
* :star: Add `EndpointList::into_connect_handler()` and `into_connect_handler_with_options()` to build a `ClientConnectionHandler` from an endpoint list. See [#433](https://github.com/stepfunc/dnp3/pull/433).
* :shield: Fix inverted `MinTlsVersion` mapping, which affects 1.6.0 through 1.7.0-RC3. See [#437](https://github.com/stepfunc/dnp3/issues/437).
* :bell: **Behavior change for existing TLS configurations.** Users who set `V13` were silently permitting TLS 1.2 and will now reject peers that do not support TLS 1.3. Users on the default `V12` (including all bindings users who never overrode it) will now negotiate TLS 1.3 where the peer supports it, rather than being pinned to TLS 1.2.
* :shield: Update `rustls` to 0.23.45 to resolve [RUSTSEC-2026-0285](https://rustsec.org/advisories/RUSTSEC-2026-0285), in which TLS 1.3 handshake messages were accepted across encryption level boundaries. See [#447](https://github.com/stepfunc/dnp3/pull/447).
* :shield: Update `rustls-webpki` to 0.103.13 to resolve [RUSTSEC-2026-0098](https://rustsec.org/advisories/RUSTSEC-2026-0098) and [RUSTSEC-2026-0099](https://rustsec.org/advisories/RUSTSEC-2026-0099), both concerning incorrect acceptance of X.509 name constraints. Exposure is limited to `CertificateMode::AuthorityBased`.
* :bell: **These two dependency updates only affect the prebuilt binary distributions of the bindings (C/C++, .NET, Java).** Rust consumers of the `dnp3` crate pick up the patched dependencies automatically on rebuild.
* :shield: Add security policy and automated supply chain scanning. See [#394](https://github.com/stepfunc/dnp3/pull/394), [#440](https://github.com/stepfunc/dnp3/pull/440).
* :wrench: Add quality gate to prevent releases when tests fail. See [#393](https://github.com/stepfunc/dnp3/pull/393).
* :wrench: Automate cargo publish to crates.io in CI release process. See [#407](https://github.com/stepfunc/dnp3/pull/407).
* :wrench: Better CLI examples with improved organization and documentation. See [#375](https://github.com/stepfunc/dnp3/pull/375).
* :wrench: Refactor release workflow into separate idempotent jobs for improved reliability.
* :bell: **Rust-only change.** The no-spawn TCP outstation server APIs (`Server::add_outstation_no_spawn` and `Server::bind_no_spawn`) no longer attach a tracing span to the futures they return, so non-spawning callers retain full control over instrumentation. Callers that relied on the automatic `dnp3-outstation-tcp` / `tcp-server` spans should wrap the returned future in their own span. See [#433](https://github.com/stepfunc/dnp3/pull/433).
* :book: Update TLS documentation to clarify empty string behavior for certificate passwords. See [#389](https://github.com/stepfunc/dnp3/pull/389).
* :bug: Reset the outstation event buffer on session teardown. Events left mid-delivery when a link died were previously stranded and never re-reported on reconnect, and stale selected events could leak into a later response. See [#423](https://github.com/stepfunc/dnp3/issues/423).
* :bug: Avoid an index overflow when iterating ranged octet string data whose final index is `u16::MAX`. This only ever tripped the debug-build overflow check after the last item had been yielded; release builds wrapped and produced correct output. See [#422](https://github.com/stepfunc/dnp3/pull/422).
### 1.6.0 ###
* :star: Add master station support for writing files to the outstation. See [#338](https://github.com/stepfunc/dnp3/pull/338).
* :star: Add master station support for command events (groups 13 and 43). See [#332](https://github.com/stepfunc/dnp3/pull/332).
* :star: Add master station support for group 102. See [#335](https://github.com/stepfunc/dnp3/pull/335).
* :star: Add master and outstation support for UDP. See [#353](https://github.com/stepfunc/dnp3/pull/353).
* :star: Add master station support for acting as a TCP server. See [#358](https://github.com/stepfunc/dnp3/pull/358).
* :star: Add ability to update flags and timestamp without knowing the current value. See [#365](https://github.com/stepfunc/dnp3/pull/365).
* :star: Obtain TCP port from server in Rust API. [#331](https://github.com/stepfunc/dnp3/pull/331).

### 1.5.2 ###
* :bug: Fix bug where the outstation would sleep before all unsolicited data was transmitted. See [#341](https://github.com/stepfunc/dnp3/pull/341).

### 1.5.1 ###
* :wrench: Update to oo-bindgen 0.8.6 to improve Java native library loading. See [oo-bindgen #124](https://github.com/stepfunc/oo_bindgen/pull/124).
* :bell: **This release only affects the Java distribution**. It is equivalent to 1.5.0 for other distributions.

### 1.5.0 ###
* :star: Add configuration option that allows outstation to respond to any master. See [#316](https://github.com/stepfunc/dnp3/pull/316).
* :star: Add optional [serde](https://crates.io/crates/serde) support for public config types in Rust. See [#303](https://github.com/stepfunc/dnp3/pull/303).
* :wrench: Fix cmake download when building C/C++ examples. See [#307](https://github.com/stepfunc/dnp3/pull/307).
* :book: Fix FFI docs for g12v1 and remove g12v0 and g41v0. See [#308](https://github.com/stepfunc/dnp3/pull/308)
* :bug: Fix master task scheduling CPU thrashing under certain conditions. See [#312](https://github.com/stepfunc/dnp3/pull/312).
* :bug: Fix bug where `AssociationInformation::task_fail` was not properly being called for some tasks. See [#313](https://github.com/stepfunc/dnp3/pull/313).
* :bug: Update rx509 to 0.2.1 to fix ASN.1 GeneralizedTime parsing. See [RASN #2](https://github.com/stepfunc/rasn/pull/2).

### 1.4.1 ###
* :bug: Bump rustls to 0.21.1 to resolve [#300](https://github.com/stepfunc/dnp3/issues/300).

### 1.4.0 ###
* :wrench: Update to rustls 0.21.0 which allows peer names with IP addresses in the SAN extension.
* :wrench: Move common TLS configuration to its own crate shared with our Modbus library.
* :star: PEM parser now supports extracting PKCS#1 private keys, i.e. PEM files with `BEGIN RSA PRIVATE KEY`.
* :star: X.509 name verification may now be disabled in the TLS client and server configurations.
* :book: Documentation improvements in the bindings via [oo-bindgen 0.8.3](https://github.com/stepfunc/oo_bindgen/blob/main/CHANGELOG.md).

### 1.3.0 ###
* :star: Add master and outstation support for device attributes (group 0).
* :star: Add master support for reading files and directories. See [#281](https://github.com/stepfunc/dnp3/pull/281).
* :star: Add ability to specify TCP/TLS client local adapter and connect timeout. See [#254](https://github.com/stepfunc/dnp3/pull/254).
* :star: Add master support for receiving frozen analog inputs (groups 31 and 33). See [#256](https://github.com/stepfunc/dnp3/pull/256).
* :star: Add master and outstation support for analog inputs dead-bands (group 34). See [#257](https://github.com/stepfunc/dnp3/pull/257).
* :star: Add master API for sending freeze requests. Add freeze-at-time to outstation. See [#263](https://github.com/stepfunc/dnp3/pull/263).
* :star: Add a mechanism to the bindings to shut down the Runtime with a timeout. See [#271](https://github.com/stepfunc/dnp3/pull/271).
* :star: Add outstation APIs for tracking the lifetime of events. See [#273](https://github.com/stepfunc/dnp3/pull/273).
* :star: Add enable/disable methods to outstation instances. See [#278](https://github.com/stepfunc/dnp3/pull/278).
* :star: Add TCP/TLS client modes to the outstation API. See [#279](https://github.com/stepfunc/dnp3/pull/279).
* :bug: Fix incorrect encoding of octet-string events when adjacent events have different lengths. See [#269](https://github.com/stepfunc/dnp3/pull/270).
* :bug: Fix bug where the outstation would respond to a master other than the one configured. See [#284](https://github.com/stepfunc/dnp3/pull/284).
* :book: Various FFI documentation improvements. See [#250](https://github.com/stepfunc/dnp3/pull/250).

### 1.2.0 ###
* :star: Enable TCP_NODELAY by default. See [#218](https://github.com/stepfunc/dnp3/pull/218).
* :star: Enable full link-time optimization (LTO) in release builds. See [#223](https://github.com/stepfunc/dnp3/pull/223).
* :star: Add support for 3 MUSL Linux targets to C/C++ and .NET. See [#228](https://github.com/stepfunc/dnp3/pull/228).
* :star: Use only dependencies from crates.io allowing first release there. See [#227](https://github.com/stepfunc/dnp3/pull/227).
* :star: Internal refactoring to promote code reuse with Rodbus. See: [#220](https://github.com/stepfunc/dnp3/pull/220), [#221](https://github.com/stepfunc/dnp3/pull/221), [#222](https://github.com/stepfunc/dnp3/pull/222).

### 1.1.0 ###
* :star: TCP/TLS server can now filter IPv4 addresses with wildcards. See [#208](https://github.com/stepfunc/dnp3/pull/208).
* :star: Rust crate and FFI/JNI libraries can now be compiled without TLS and/or serial support. See [#212](https://github.com/stepfunc/dnp3/pull/212).
* :star: Add a way to spawn a serial outstation that is tolerant to the port being removed from the OS. See [#215](https://github.com/stepfunc/dnp3/pull/215).
* :star: Produce enhanced third-party license reports for FFI and JNI bindings.

### 1.0.1 ###
* :bug: Fix panic when creating serial outstation [#203](https://github.com/stepfunc/dnp3/pull/203).
* :star: Log when OVERFLOW or EVENT classes available IIN bits causes a poll to be scheduled. [#25](https://github.com/stepfunc/dnp3/pull/205).
* :star: Build all Linux FFI/JNI artifacts using rust-cross [#197](https://github.com/stepfunc/dnp3/pull/197).
* :star: Newer rust-cross version produces more portable Linux libraries (older GLIBC).

### 1.0.0 ###
* First release with stable API
