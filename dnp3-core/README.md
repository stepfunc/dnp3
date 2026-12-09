Commercial library by [Step Function I/O](https://stepfunc.io/)

# DNP3 core

The sans-I/O DNP3 (IEEE 1815) master and outstation that the [`dnp3`](https://crates.io/crates/dnp3)
crate runs on [Tokio](https://tokio.rs/). Each role is a full stack, its application layer state
machine with the link and transport layers beneath it, that does no I/O, reads no clock and spawns
nothing, so you can run it on any runtime: Tokio, an embedded executor, or a blocking loop on bare
metal. It's `no_std` with `alloc`; its `std` feature adds the I/O causes of `std::io` and wall time
from `SystemTime`. It logs through the [`tracing`](https://crates.io/crates/tracing) crate when its
`tracing` feature is on, and logs nothing otherwise. It builds for targets without atomic
compare-and-swap, such as Cortex-M0 and M0+ (`thumbv6m`) and `riscv32imc`, with that feature off,
since `tracing` needs them.

This crate is for embedded targets and for applications with a runtime or an I/O loop of their own.
Most applications use the `dnp3` crate, which provides TCP, TLS, UDP and serial transports, Tokio
I/O loops that run both roles, the handles that control them, and bindings for C, C++, .NET and
Java.

# Running a master or outstation

When a connection is up, your I/O loop begins a session of the role and calls the session's `poll`
with the time, and the role says the one thing to do next: write the bytes it offers, handle the
input it has ready, whose callbacks run in the future that returns, read into the space it lends
until a deadline, or end the session. The role decides the order of everything it sends, handles
and times out, so the loop keeps nothing between two polls. The tokens in `driver` borrow the role
while each step is underway, so the steps can only be taken in the order the role hands them out.
Your I/O code ends the session when its connection ends, giving the master the reason, which it
reports to the requests it fails; dropping the outstation's session ends it.

The documentation of the `driver` module is the guide to writing that loop: what each step owes the
role, the time, sessions, and what is left to your I/O code.

Two examples are each the whole integration in one loop, on a blocking TCP socket, using nothing
but `std`:

- [`examples/blocking_outstation.rs`](examples/blocking_outstation.rs), an outstation that serves
  one master at a time. Run it with
  `cargo run -p dnp3-core --features std --example blocking_outstation`.
- [`examples/blocking_master.rs`](examples/blocking_master.rs), a master that polls one outstation
  and prints what it receives. Run it with
  `cargo run -p dnp3-core --features std --example blocking_master`.

# Cargo features and targets

The crate is `no_std` with `alloc`, and has one optional feature, which is off by default:

* `std` - Adds the I/O causes of `std::io` as reasons a session ended, wall time from `SystemTime`,
  and the per-thread dispatchers of `tracing`.

The target needs atomic pointer operations: Cortex-M3 and up are supported, while Cortex-M0 and M0+
(`thumbv6m`) and `riscv32imc` are not.

The minimum supported Rust version is 1.100.

# License

This crate is made available under a non-commercial / non-production license.
Refer to [`LICENSE.txt`](https://raw.githubusercontent.com/stepfunc/dnp3/main/LICENSE.txt) for the terms
of this non-commercial license.

This software is publicly available, but is not "open source".
__You must purchase a commercial license to use this software for profit.__

Please inquire about commercial licensing on our website:

[https://stepfunc.io/contact/](https://stepfunc.io/contact/)

### AI-assisted development

Subject to the applicable license, AI assistants are welcome for evaluating, integrating, debugging,
and testing this library and for authorized maintenance. Section 2.6 prohibits using the library,
its source, documentation, tests, binaries, or derived materials to design, develop, specify, test,
validate, or improve any other implementation of a protocol it implements, including through
requirement extraction or use as a reference, oracle, or test peer. This applies regardless of
commercial, open-source, private, or competitive status, subject to the exceptions in the agreement.
The license does not permit redistributing the software, including sending it to an AI service for
any of those purposes. Text and data mining rights, including for AI training, are reserved subject
to the permissions and exceptions stated in Section 3.3. This summary does not amend the license.
The `LICENSE.txt` included with each release governs that release; the latest versions are
[`LICENSE.txt`](https://github.com/stepfunc/dnp3/blob/main/LICENSE.txt) and
[`AGENTS.md`](https://github.com/stepfunc/dnp3/blob/main/AGENTS.md).
