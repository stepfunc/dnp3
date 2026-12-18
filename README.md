![Step Function I/O](./sfio_logo.png)

Commercial DNP3 (IEEE 1815) library by [Step Function I/O](https://stepfunc.io/): a Subset Level 4 master
and outstation in safe Rust, with bindings for C, C++, .NET and Java.

- [dnp3](dnp3/README.md): the master and outstation on Tokio, with TCP, TLS, UDP and serial transports.
  Start here. The bindings are built on it.
- [dnp3-core](dnp3-core/README.md): the `no_std` sans-I/O protocol stack that dnp3 runs, for embedded
  targets and for applications with a runtime or an I/O loop of their own.

The [guide](https://docs.stepfunc.io/dnp3/2.0.0-M1/guide/) explains the library's concepts and configuration
in Rust and every binding, and the [changelog](CHANGELOG.md) lists what changed in each release. The guide's
[interoperability page](https://docs.stepfunc.io/dnp3/2.0.0-M1/guide/docs/interop#subset-levels) names the one Level 4 request the outstation
refuses by design and the features beyond Level 4.

# License

This software is publicly available under a non-commercial / non-production license, but it is not
"open source". See [`LICENSE.txt`](LICENSE.txt) for the terms and
[https://stepfunc.io/contact/](https://stepfunc.io/contact/) for commercial licensing.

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
See [`LICENSE.txt`](LICENSE.txt) and [`AGENTS.md`](AGENTS.md).