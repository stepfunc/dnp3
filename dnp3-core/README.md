Commercial library by [Step Function I/O](https://stepfunc.io/)

# DNP3 core

The sans-I/O DNP3 (IEEE 1815) master and outstation that the [`dnp3`](https://crates.io/crates/dnp3)
crate runs on [Tokio](https://tokio.rs/). Each role is a full stack, its application layer state
machine with the link and transport layers beneath it, that does no I/O, reads no clock and spawns
nothing, so any runtime can drive it: Tokio, an embedded executor, or a blocking loop on bare
metal. It's `no_std` with `alloc`; its `std` feature adds the I/O causes of `std::io` and wall time
from `SystemTime`. The master shares its poll requests through `alloc::sync::Arc`, so the target
needs pointer-width atomics: Cortex-M3 and later (`thumbv7m` and up) have them, `thumbv6m` doesn't.

A driver calls a role's `poll` with the time, and the role says what to do next: write the bytes
of one frame, or run its read arm until a deadline. The read arm says whether to write a link-layer
reply, read more bytes, or hand the role input, whose callbacks run in the future it returns. The
tokens in `driver` borrow the role while each step is underway, so the steps can only be taken in
the order the role hands them out. The driver ends a session when its connection ends, giving the
master the reason, which it reports to the requests it fails.

Most applications use the `dnp3` crate, which provides TCP, TLS, UDP and serial transports, the
Tokio drivers and their handles, and bindings for C, C++, .NET and Java.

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
