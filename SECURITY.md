# Security

Please report problems privately: on the repository's **Security** tab, choose *Report a
vulnerability*. Please do not open a public issue for them.

Only the latest version gets fixes. Clients install it by themselves; servers say when
there is one.

What the server and client protect against, and what they do not, is in the
[server guide](docs/server.md#security-and-privacy). The tests in
[`crates/server/tests`](crates/server/tests/behaviour.rs) try the attacks.
