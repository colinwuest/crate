# Development

## Building

You need Rust ([rustup](https://rustup.rs)). On Windows, rustup also offers to install the
Visual Studio Build Tools, which are needed too.

    cargo build --release

The programs are then in `target/release`: `crate-voice.exe` and
`crate-server.exe`. `crate-voice.exe --test-voice` starts the [test voice](test-voice.md).

The server also builds on Linux:

    cargo build --release -p acre-server

## Tests

    cargo test

| What | Where |
| --- | --- |
| Message parsing, sound upload, channel choice, engine behaviour, version recognition | `crates/core` |
| Encoding, recognising other versions, quality grades | `crates/proto` |
| Configuration, rate limits, and the server under attack by an imitation client (`crates/dummy`) | `crates/server` |
| Signatures, damaged downloads, versions | `crates/update` |
| Every button and setting of the window | `crates/client/tests/window.rs` (Windows) |
| The server program from start to end | `crates/server/tests/program.rs` |
| Jitter buffer, levelling, resampling, statistics, settings, flags, installing and removing | `crates/client` |
| Real server and clients with an imitation game: positions, radios, reconnecting, a lossy line, the test voice | `crates/client/tests` (Windows) |

The end-to-end tests run in real time and take about 20 seconds. Two of them can do more:

- **Automatic volume** needs a recording of speech, and passes without testing anything
  if there is none. Windows can make one:

  ```powershell
  powershell -ExecutionPolicy Bypass -File tools/speech.ps1 $PWD\speech.wav
  $env:ACRE_SPEECH_WAV = "$PWD\speech.wav"
  cargo test
  ```

- **The session** can go through ACRE2's real game extension instead of an imitation. Set
  `ACRE_ARMA_DLL` to the path of `ACRE2Arma_x64.dll`. Close CRATE and TeamSpeak first.

  ```powershell
  $env:ACRE_ARMA_DLL = "C:\path\to\@acre2\ACRE2Arma_x64.dll"
  cargo test -p acre-client --test end_to_end a_session
  ```

The tests of the window use the real page in a real window far outside of the screen. They find
things by the names that screen readers read out, and click and type like a person, with the
[protocol of the browser's developer tools](https://chromedevtools.github.io/devtools-protocol/). Two tests
install, start, update and remove the real program in a temporary folder, and show its window
for a few seconds. Questions and the clipboard are tested on a desktop that nobody sees.

### How much of the code is tested

    cargo install cargo-llvm-cov
    $env:CRATE_PAGE_COVERAGE = "$PWD\target\page"
    cargo llvm-cov --workspace --exclude acre-oracle --lcov --output-path lcov.info
    python tools/coverage.py lcov.info 99 --page=target/page --missing

The variable is for the JavaScript of the window: its tests write there what they ran of it.

This counts lines of the program only: the tests themselves, the imitation client, the
examples and `acre-oracle` are left out, as they would only make the figure look better.
What is missing on a PC with a sound card is mostly what goes wrong rarely, only runs while the window
closes, or without WebView2. The build on GitHub has no sound card; 99 % are needed there. The few lines that are only for Linux are not in the figure;
the same tests run there, too.

### Looking at the window

    cargo run -p acre-client --example scene -- main dark

shows the window with an invented server and players in it, without Arma or a sound device.
Others are `wide` (with the chat), `settings`, `strict` (settings where only push to talk is allowed), `login`, `connecting`, `trouble` and `setup`, each `light` or `dark`.
With a file name at the end it saves a picture. `tools/pictures.ps1` takes all those in
`docs/images`, with the frame of the window.

### The logo

It is drawn in `crates/client/ui/logo.svg`, and simpler for small sizes in
`assets/logo-small.svg`. `tools/icon.py` makes the icon from both.

### Many players

`crates/dummy/examples/load.rs` fills a running server with imitation players, some of
them talking, and measures what arrives and how late.

## Comparing with the original plugin

`acre-oracle` loads the original TeamSpeak plugin, pretends to be TeamSpeak and the game,
gives it and CRATE's engine the same input, and compares messages and sound. It covers
voices around the listener, radios at different signal strengths, loudspeakers, foreign
languages, sounds and more.

    cargo run --release -p acre-oracle -- path\to\acre2_win64.dll 2

Use a copy of `acre2_win64.dll` from the mod's `plugin` folder. The second value is the
number of output channels: 2, 6 or 8. It recognises 2.9 and later versions by itself.
The original also needs `X3DAudio1_7.dll` from Microsoft's
[DirectX End-User Runtimes (June 2010)](https://www.microsoft.com/en-us/download/details.aspx?id=8109).
A PC with Arma 3 normally has it.

**Run this after any change to `crates/core`.** The original's DLLs are not part of this
repository; take them from [ACRE2's releases](https://github.com/IDI-Systems/acre2/releases).

## Trying the window without a group

    cargo run --release -p acre-client --example crowd -- 127.0.0.1:9990 password 60

fills a server with imitation players for 60 seconds. The pictures in this documentation
were made with it.

## Trying the installer

In a debug build, `CRATE_INSTALL_ROOT` makes the installer use that folder instead of the
real places:

```powershell
cargo build -p acre-client
copy target\debug\crate-voice.exe target\debug\CRATE-Setup.exe
$env:CRATE_INSTALL_ROOT = "$PWD\target\try"
target\debug\CRATE-Setup.exe
```

Debug builds never look for updates.

## Continuous integration

| Workflow | When | |
| --- | --- | --- |
| [CI](../.github/workflows/ci.yml) | Every push and pull request | Formatting, Clippy without warnings, all tests on Windows including automatic volume, a release build that is installed and removed, tests of the server and its Docker image on Linux, and a check for known vulnerabilities in libraries, also weekly |
| [Release](../.github/workflows/release.yml) | Tags such as `v0.2.0` | See below |
| [Compare with ACRE2](../.github/workflows/compare.yml) | Changes to the engine, and by hand | Downloads both supported releases of ACRE2, runs the comparison for 2, 6 and 8 speakers, and a session through each real game extension |

Before opening a pull request:

    cargo fmt --all
    cargo clippy --workspace --all-targets -- -D warnings
    cargo test

## Releasing

1. Set the version in `Cargo.toml` and run `cargo check` so that `Cargo.lock` follows.
2. Add a section `## <version>` to `CHANGELOG.md`. It becomes the release's description.
3. Commit, wait for CI, then push a tag:

       git tag v0.2.0
       git push origin v0.2.0

The workflow tests, builds, signs and publishes, on GitHub and then the server for Linux on
Docker Hub. **Within hours every running client and
server downloads the release**, so a broken one has to be followed by a higher version;
they never go back. Servers use the bare programs, `crate-server-windows.exe` and
`crate-server-linux`; the packages next to them are for people.

Releases are signed with the repository secret `UPDATE_KEY`, an Ed25519 private key in PEM
form. Its public half is in `crates/update/src/lib.rs`. GitHub does not show secrets again,
so keep a copy elsewhere. Without the key, installed clients cannot be updated any more.
The secret `DOCKERHUB_TOKEN` is an access token of Docker Hub that may read and write; the
image's name is at the top of the workflow. `tools/try-image.sh` tests an image.

Forks need a key of their own:

    openssl genpkey -algorithm ed25519 -out key.pem
    openssl pkey -in key.pem -pubout -outform DER | tail -c 32 | xxd -p -c 64

## Passing on programs

The GPLv3 asks you to offer the source along with the programs. The libraries inside ask
for their licence texts to be included. This collects them, and
`CRATE_THIRD_PARTY` puts them into the installer, as releases do:

    python tools/third-party.py x86_64-pc-windows-msvc THIRD-PARTY.txt
    $env:CRATE_THIRD_PARTY = "$PWD\THIRD-PARTY.txt"
    cargo build --release

Contributions are accepted under the GPLv3, like the rest.
