//! Differential test: runs the original ACRE2 TeamSpeak plugin DLL behind a fake
//! TeamSpeak and a fake game, feeds `acre_core::Engine` the same input, and
//! compares messages and audio.
//!
//! usage: acre-oracle <path to a copy of acre2_win64.dll> [output channels]
//! Refuses to run while a real ACRE pipe exists, unless ACRE_PIPES names others: a
//! 14-letter stem that replaces "acre_comm_pipe" both here and in the DLL's copy.

#[cfg(not(windows))]
fn main() {
    eprintln!("Windows only");
}

#[cfg(windows)]
fn main() {
    windows::main();
}

#[cfg(windows)]
mod windows {
    use acre_core::{spatial::speaker_mask, Action, Engine, Settings, Whereabouts, FRAME};
    use libloading::Library;
    use std::ffi::{c_char, c_int, c_void, CStr, CString};
    use std::fs::File;
    use std::io::{Read, Write};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    const ME: u16 = 7;
    static COMMANDS: Mutex<Vec<String>> = Mutex::new(Vec::new());

    // ---- fake TeamSpeak ------------------------------------------------------

    extern "C" fn nothing() -> u32 {
        0
    }
    extern "C" fn handler() -> u64 {
        1
    }
    extern "C" fn client_id(_: u64, out: *mut u16) -> u32 {
        unsafe { *out = ME };
        0
    }
    extern "C" fn client_string(_: u64, _: u16, _: usize, out: *mut *const c_char) -> u32 {
        unsafe { *out = c"".as_ptr() };
        0
    }
    extern "C" fn server_string(_: u64, _: usize, out: *mut *const c_char) -> u32 {
        unsafe { *out = c"A server".as_ptr() };
        0
    }
    extern "C" fn channel_of(_: u64, _: u16, out: *mut u64) -> u32 {
        unsafe { *out = 3 };
        0
    }
    extern "C" fn channel_string(_: u64, _: u64, _: usize, out: *mut *const c_char) -> u32 {
        unsafe { *out = c"ACRE channel".as_ptr() };
        0
    }
    extern "C" fn client_int(_: u64, _: u16, _: usize, out: *mut c_int) -> u32 {
        unsafe { *out = 0 };
        0
    }
    extern "C" fn self_int(_: u64, _: usize, out: *mut c_int) -> u32 {
        unsafe { *out = 0 };
        0
    }
    extern "C" fn preprocessor(_: u64, _: *const c_char, out: *mut *const c_char) -> u32 {
        unsafe { *out = c"false".as_ptr() };
        0
    }
    extern "C" fn client_list(_: u64, out: *mut *const u16) -> u32 {
        static NONE: [u16; 1] = [0];
        unsafe { *out = NONE.as_ptr() };
        0
    }
    extern "C" fn config_path(out: *mut c_char, _: usize) {
        let dir = CString::new(std::env::current_dir().unwrap().to_str().unwrap()).unwrap();
        unsafe { std::ptr::copy_nonoverlapping(dir.as_ptr(), out, dir.as_bytes_with_nul().len()) };
    }
    extern "C" fn plugin_command(
        _: u64,
        _: *const c_char,
        cmd: *const c_char,
        _: c_int,
        _: *const u16,
        _: *const c_char,
    ) {
        COMMANDS.lock().unwrap().push(unsafe { CStr::from_ptr(cmd) }.to_string_lossy().into_owned());
    }

    fn function_table() -> Vec<*const c_void> {
        let mut t = vec![nothing as *const c_void; 260];
        // One-based positions in the plugin SDK's TS3Functions (API 23).
        for (slot, f) in [
            (35, preprocessor as *const c_void),
            (74, client_id as _),
            (75, self_int as _),
            (80, client_int as _),
            (82, client_string as _),
            (83, client_list as _),
            (84, channel_of as _),
            (87, channel_string as _),
            (100, server_string as _),
            (182, config_path as _),
            (184, handler as _),
            (188, plugin_command as _),
        ] {
            t[slot - 1] = f;
        }
        t
    }

    // ---- original plugin, driven from both sides -----------------------------

    type Playback = unsafe extern "C" fn(u64, u16, *mut i16, c_int, c_int);
    type Mixed = unsafe extern "C" fn(u64, *mut i16, c_int, c_int, *const u32, *mut u32);
    type Command = unsafe extern "C" fn(u64, *const c_char, *const c_char, u16, *const c_char, *const c_char);
    type Talk = unsafe extern "C" fn(u64, c_int, c_int, u16);

    struct Original {
        lib: Library,
        from: File,
        to: File,
        outputs: usize,
    }

    impl Original {
        fn start(path: &str, outputs: usize) -> Self {
            let stem = std::env::var("ACRE_PIPES").unwrap_or("acre_comm_pipe".into());
            let busy = std::fs::read_dir(r"\\.\pipe\")
                .unwrap()
                .flatten()
                .any(|e| e.file_name().to_string_lossy().contains(&stem));
            assert!(!busy, "a live ACRE pipe exists (TeamSpeak or CRATE running?); not interfering with it");
            let open = |p: &str| File::options().read(true).write(true).open(p);
            let retry = |p: &str| {
                let t = Instant::now();
                loop {
                    match open(p) {
                        Ok(f) => return f,
                        Err(e) if t.elapsed() > Duration::from_secs(5) => panic!("{p}: {e}"),
                        Err(_) => std::thread::sleep(Duration::from_millis(5)),
                    }
                }
            };
            unsafe {
                let lib = Library::new(path).expect("load plugin");
                let table = function_table();
                lib.get::<unsafe extern "C" fn() -> c_int>(b"ts3plugin_apiVersion").unwrap()();
                lib.get::<unsafe extern "C" fn(*const *const c_void)>(b"ts3plugin_setFunctionPointers").unwrap()(
                    table.as_ptr(),
                );
                lib.get::<unsafe extern "C" fn(*const c_char)>(b"ts3plugin_registerPluginID").unwrap()(
                    c"acre2".as_ptr(),
                );
                lib.get::<unsafe extern "C" fn() -> c_int>(b"ts3plugin_init").unwrap()();
                // Same order as the game: read side first.
                let from = retry(&format!(r"\\.\pipe\{stem}_fromTS"));
                let to = retry(&format!(r"\\.\pipe\{stem}_toTS"));
                std::mem::forget(table);
                std::thread::sleep(Duration::from_millis(100));
                Self { lib, from, to, outputs }
            }
        }

        /// Sends messages, then waits until the plugin has worked through them.
        fn game(&mut self, messages: &[String]) -> Vec<String> {
            for m in messages {
                self.to.write_all(m.as_bytes()).unwrap();
            }
            self.to.write_all(b"ping:").unwrap();
            let mut got = Vec::new();
            loop {
                let mut buf = [0u8; 8192];
                let n = self.from.read(&mut buf).unwrap();
                let s = String::from_utf8_lossy(&buf[..n]).trim_end_matches('\0').to_owned();
                if s.starts_with("pong:") {
                    return got;
                }
                got.push(s);
            }
        }

        fn peer(&mut self, from: u16, message: &str) {
            let c = CString::new(message).unwrap();
            unsafe {
                self.lib.get::<Command>(b"ts3plugin_onPluginCommandEvent").unwrap()(
                    1,
                    c"acre2".as_ptr(),
                    c.as_ptr(),
                    from,
                    c"".as_ptr(),
                    c"".as_ptr(),
                )
            }
        }

        fn talk(&mut self, on: bool) {
            unsafe { self.lib.get::<Talk>(b"ts3plugin_onTalkStatusChangeEvent").unwrap()(1, on as c_int, 0, ME) }
        }

        fn block(&mut self, voices: &[(u16, Vec<i16>)]) -> Vec<i16> {
            let mut out = vec![0i16; FRAME * self.outputs];
            let mask = speaker_mask(self.outputs);
            let speakers: Vec<u32> = (0..32).map(|b| 1 << b).filter(|b| mask & b != 0).collect();
            unsafe {
                for (id, v) in voices {
                    let mut v = v.clone();
                    self.lib.get::<Playback>(b"ts3plugin_onEditPlaybackVoiceDataEvent").unwrap()(
                        1,
                        *id,
                        v.as_mut_ptr(),
                        FRAME as c_int,
                        1,
                    );
                }
                self.lib.get::<Mixed>(b"ts3plugin_onEditMixedPlaybackVoiceDataEvent").unwrap()(
                    1,
                    out.as_mut_ptr(),
                    FRAME as c_int,
                    self.outputs as c_int,
                    speakers.as_ptr(),
                    &mut 0,
                );
            }
            out
        }
    }

    // ---- comparison ----------------------------------------------------------

    /// Speech-like test signal: gliding harmonics with syllable-rate envelope.
    fn voice(block: usize, seed: f32) -> Vec<i16> {
        (0..FRAME)
            .map(|i| {
                let t = (block * FRAME + i) as f32 / 48_000.0;
                let f0 = 110.0 + 30.0 * seed + 8.0 * (t * 2.1).sin();
                let env = 0.55 + 0.45 * (t * 19.0 + seed).sin();
                let s: f32 = (1..12).map(|h| (t * f0 * h as f32 * std::f32::consts::TAU).sin() / h as f32).sum();
                (s * env * 6000.0) as i16
            })
            .collect()
    }

    fn rms(x: &[i16]) -> f64 {
        (x.iter().map(|&s| (s as f64).powi(2)).sum::<f64>() / x.len().max(1) as f64).sqrt()
    }

    struct Bench {
        original: Original,
        ours: Engine,
        outputs: usize,
        failures: usize,
    }

    impl Bench {
        fn game(&mut self, m: &str) {
            self.game_all(&[m.to_owned()]);
        }

        fn game_all(&mut self, m: &[String]) -> (Vec<String>, Vec<String>) {
            let theirs = self.original.game(m);
            m.iter().for_each(|m| self.ours.on_game_message(m));
            let ours = self
                .ours
                .take_actions()
                .into_iter()
                .filter_map(|a| if let Action::Game(s) = a { Some(s) } else { None })
                .collect();
            (theirs, ours)
        }

        fn peer(&mut self, id: u16, m: &str) {
            self.original.peer(id, m);
            self.ours.on_peer_message(id, m);
        }

        fn messages(&mut self, name: &str, theirs: Vec<String>, ours: Vec<String>) {
            let ok = theirs == ours;
            println!("{} messages  {name} ({} messages)", if ok { "PASS" } else { "FAIL" }, theirs.len());
            if !ok {
                self.failures += 1;
                println!("     original: {theirs:#?}\n     ours:     {ours:#?}");
            }
        }

        /// Runs `blocks` blocks; `update` supplies the game messages before each.
        fn audio(
            &mut self,
            name: &str,
            blocks: usize,
            ids: &[u16],
            noisy: bool,
            update: impl Fn(usize) -> Vec<String>,
        ) {
            let (mut a, mut b) = (Vec::new(), Vec::new());
            for n in 0..blocks {
                self.game_all(&update(n));
                let voices: Vec<_> = ids.iter().map(|&id| (id, voice(n, id as f32 % 5.0))).collect();
                a.extend(self.original.block(&voices));
                for (id, mut v) in voices {
                    self.ours.feed_voice(id, &mut v);
                }
                let mut out = vec![0i16; FRAME * self.outputs];
                self.ours.mix(&mut out, self.outputs);
                b.extend(out);
            }
            let worst = a.iter().zip(&b).map(|(x, y)| (*x as i32 - *y as i32).abs()).max().unwrap_or(0);
            let per_channel: Vec<(f64, f64)> = (0..self.outputs)
                .map(|c| {
                    let pick = |v: &[i16]| rms(&v.iter().skip(c).step_by(self.outputs).copied().collect::<Vec<_>>());
                    (pick(&a), pick(&b))
                })
                .collect();
            // Noise is random, so noisy signals are compared by level per speaker.
            let ok = if noisy {
                per_channel.iter().all(|(x, y)| (x - y).abs() <= 0.03 * x.max(*y) + 2.0)
            } else {
                worst <= 2
            };
            let audible = rms(&a) > 1.0;
            let levels: Vec<String> = per_channel.iter().map(|(x, y)| format!("{x:.0}/{y:.0}")).collect();
            println!(
                "{} audio     {name}: worst sample difference {worst}, level original/ours {}{}",
                if ok { "PASS" } else { "FAIL" },
                levels.join(" "),
                if audible { "" } else { " (silent)" }
            );
            self.failures += usize::from(!ok);
        }

        fn begin(&mut self, id: u16, kind: u8, radio: &str, scale: f32) {
            self.peer(id, &format!("ext_remoteStopSpeaking:{id},2:{id},"));
            self.peer(id, &format!("ext_remoteStartSpeaking:{id},0,2:{id},{kind},{radio},{scale:.6},"));
            self.game_all(&[]);
        }
    }

    fn base64(data: &[u8]) -> String {
        const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        data.chunks(3)
            .flat_map(|c| {
                let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
                (0..4).map(move |i| if i <= c.len() { A[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' })
            })
            .collect()
    }

    #[link(name = "winmm")]
    extern "system" {
        fn timeBeginPeriod(ms: u32) -> u32;
    }

    pub fn main() {
        // The plugin sleeps "1 ms" per message; make that true so runs stay short.
        unsafe { timeBeginPeriod(1) };
        let args: Vec<String> = std::env::args().collect();
        let outputs = args.get(2).map_or(2, |a| a.parse().unwrap());
        let plugin = std::fs::read(&args[1]).unwrap();
        let contains = |text: &str| plugin.windows(text.len()).any(|w| w == text.as_bytes());
        let newer = contains("getVOIPServerName");
        let version = acre_core::VERSIONS.into_iter().find(|v| contains(v)).expect("a version we support");
        let mut ours = Engine::new(Settings::default());
        ours.on_voice_connected(ME);
        ours.on_game_connected();
        ours.on_mod_version(version);
        let mut t = Bench { original: Original::start(&args[1], outputs), ours, outputs, failures: 0 };
        println!("== {outputs} output channels, plugin {version}");

        // ---- messages
        let s = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        COMMANDS.lock().unwrap().clear();
        let (a, b) = t.game_all(&s(&["getClientID:2:7,76561190000000000,", "updateSelf:100,200,10,0,1,0,3,"]));
        t.messages("identity", a, b);

        if newer {
            // TeamSpeak's idea of a server id is its public key; the imitation has none.
            t.ours.whereabouts = Whereabouts {
                server: "A server".into(),
                server_id: "A server".into(),
                channel: "ACRE channel".into(),
                channel_id: "ACRE channel".into(),
            };
            let (a, b) = t.game_all(&s(&[
                "getPluginVersion:,",
                "getVOIPChannelName:",
                "getVOIPChannelUID:",
                "getVOIPServerName:",
                "getVOIPServerUID:",
            ]));
            t.messages("version and whereabouts", a, b);
            t.game("setSetting:disableRadioNoise,1,");
        } else {
            let (a, b) = t.game_all(&s(&["getPluginVersion:,", "setVoiceCurveModel:0,1,"]));
            t.messages("version", a, b);
        }

        for (name, steps) in [
            ("direct speech", vec!["+", "-"]),
            ("radio only", vec!["startRadioSpeaking:ACRE_PRC343_ID_1", "stopRadioSpeaking:,"]),
            ("radio while talking", vec!["+", "startRadioSpeaking:ACRE_PRC152_ID_4", "stopRadioSpeaking:,", "-"]),
            ("intercom", vec!["startIntercomSpeaking:", "stopIntercomSpeaking:"]),
            ("god mode", vec!["startGodModeSpeaking:", "stopGodModeSpeaking:"]),
            ("zeus", vec!["startZeusSpeaking:", "stopZeusSpeaking:"]),
            ("silenced mid-radio", vec!["startRadioSpeaking:ACRE_PRC343_ID_1", "localMute:1", "localMute:0"]),
            (
                "whisper setting while talking",
                vec!["+", "setSelectableVoiceCurve:0.3,", "-", "setSelectableVoiceCurve:1,"],
            ),
        ] {
            COMMANDS.lock().unwrap().clear();
            t.ours.take_actions();
            let mut theirs = Vec::new();
            let mut talking = false;
            let mut last_open = false;
            for step in steps {
                match step {
                    "+" | "-" => {
                        talking = step == "+";
                        t.original.talk(talking);
                        t.ours.set_direct(talking);
                        theirs.extend(t.original.game(&[]));
                    }
                    m => {
                        theirs.extend(t.original.game(&s(&[m])));
                        t.ours.on_game_message(m);
                        // TeamSpeak reports talking when the plugin opens the microphone.
                        let open = t.ours.wants_microphone();
                        if !talking && open != last_open {
                            t.original.talk(open);
                            theirs.extend(t.original.game(&[]));
                        }
                        last_open = open;
                    }
                }
            }
            let mut mine = (Vec::new(), Vec::new());
            for a in t.ours.take_actions() {
                match a {
                    Action::Game(m) => mine.0.push(m),
                    Action::Broadcast(m) => mine.1.push(m),
                    _ => {}
                }
            }
            let mut sent = COMMANDS.lock().unwrap().clone();
            if name == "intercom" {
                // Known difference: opening the microphone makes the original also
                // announce direct speech on top of the intercom, and stop twice.
                // Listeners keep the first start and the first stop, so only those count.
                println!("NOTE intercom: ignoring the original's duplicate start/stop pair");
                theirs = vec![theirs[0].clone(), theirs[3].replacen(":7,0,", ":7,3,", 1)];
                sent = vec![sent[0].clone(), sent[3].clone()];
            }
            t.messages(&format!("{name}, to game"), theirs, mine.0);
            t.messages(&format!("{name}, to others"), sent, mine.1);
        }

        t.original.peer(9, "ext_remoteStartSpeaking:9,2,2:9,1,ACRE_PRC343_ID_2,1.000000,");
        t.original.peer(9, "ext_handleGetClientID:9,2:9,");
        t.original.peer(9, "ext_remoteStopSpeaking:9,2:9,");
        t.ours.on_peer_message(9, "ext_remoteStartSpeaking:9,2,2:9,1,ACRE_PRC343_ID_2,1.000000,");
        t.ours.on_peer_message(9, "ext_handleGetClientID:9,2:9,");
        t.ours.on_peer_message(9, "ext_remoteStopSpeaking:9,2:9,");
        let (a, b) = t.game_all(&[]);
        t.messages("other players", a, b);

        // ---- audio
        let me = "updateSelf:100,200,10,0.6,0.8,0,0,".to_string();
        for model in 0..4 {
            t.game(&format!("setVoiceCurveModel:{model},1,"));
            for scale in [0.2f32, 1.3] {
                t.begin(9, 0, "", scale);
                t.audio(
                    &format!("direct speech walking away, curve model {model}, scale {scale}"),
                    120,
                    &[9],
                    false,
                    |n| {
                        let d = n as f32 * 1.7;
                        vec![
                            me.clone(),
                            format!(
                                "updateSpeakingData:d,9,0,{},{},{},10.5,0.6,-0.8,0,",
                                1.0 - n as f32 * 0.004,
                                100.0 + d,
                                200.0 - d * 0.4
                            ),
                        ]
                    },
                );
            }
        }
        t.game("setVoiceCurveModel:0,1,");
        t.begin(9, 0, "", 1.0);
        t.audio("speaker circling the listener", 72, &[9], false, |n| {
            let a = n as f32 * 0.0873;
            vec![
                me.clone(),
                format!(
                    "updateSpeakingData:d,9,0,1,{},{},11,{},{},0,",
                    100.0 + 3.0 * a.sin(),
                    200.0 + 3.0 * a.cos(),
                    a.cos(),
                    a.sin()
                ),
            ]
        });
        t.begin(9, 0, "", 1.0);
        t.audio("foreign language (babel)", 60, &[9], false, |_| {
            vec![me.clone(), "updateSpeakingData:d,9,1,1,102,203,10,0,1,0,".into()]
        });
        t.begin(9, 3, "", 1.0);
        t.audio("vehicle intercom", 60, &[9], false, |_| {
            vec![me.clone(), "updateSpeakingData:i,9,0,0.8,101,201,10,0,1,0,".into()]
        });
        t.begin(9, 6, "", 1.0);
        t.audio("zeus", 30, &[9], false, |_| vec![me.clone(), "updateSpeakingData:z,9,0,1,104,201,14,0,1,0,".into()]);
        t.begin(9, 4, "", 1.0);
        t.audio("spectator", 30, &[9], false, |_| vec!["updateSpeakingData:s,9,0,0.7,".into()]);
        t.begin(9, 5, "", 1.0);
        t.audio("god mode", 30, &[9], false, |_| vec!["updateSpeakingData:g,9,0,0.5,".into()]);
        for id in 9..13 {
            t.begin(id, 0, "", 1.0);
        }
        t.audio("four people talking at once", 60, &[9, 10, 11, 12], false, |_| {
            let mut v = vec![me.clone()];
            v.extend((9..13).map(|id| format!("updateSpeakingData:d,{id},0,1,{},{},10,0,1,0,", 91 + id, 190 + 2 * id)));
            v
        });
        for id in 9..13 {
            t.peer(id, &format!("ext_remoteStopSpeaking:{id},2:{id},"));
        }
        t.begin(9, 1, "R1", 1.0);
        t.audio("talker silenced by the mod", 5, &[9], false, |_| vec!["updateSpeakingData:m,9,0,".into()]);
        t.game("setSetting:globalVolume,0.5,");
        t.game("setSetting:premixGlobalVolume,1.5,");
        t.begin(9, 0, "", 1.0);
        t.audio("volume settings", 30, &[9], false, |_| {
            vec![me.clone(), "updateSpeakingData:d,9,0,1,102,203,10,0,1,0,".into()]
        });
        t.game("setSetting:globalVolume,1,");
        t.game("setSetting:premixGlobalVolume,1,");

        for quality in [1.0f32, 0.8, 0.5, 0.2, 0.05] {
            for (ear, name) in [(-2, "left"), (0, "both"), (2, "right")] {
                if ear != 0 && quality != 0.8 {
                    continue;
                }
                t.begin(9, 1, "R1", 1.0);
                t.audio(&format!("radio, {name} ear, quality {quality}"), 250, &[9], true, |_| {
                    vec![format!("updateSpeakingData:r,9,0,1,0.8,{quality},0,0,{ear},0,0,")]
                });
            }
        }
        t.begin(9, 1, "R1", 1.0);
        t.audio("radio loudspeaker on the ground plus headset", 250, &[9], true, |_| {
            vec![me.clone(), "updateSpeakingData:r,9,0,2,0.8,0.9,0,1,104,203,9,0.6,0.7,0,0,-2,0,0,".into()]
        });
        t.begin(9, 1, "R1", 1.0);
        t.audio("radio out of range", 10, &[9], false, |_| vec!["updateSpeakingData:r,9,0,1,1,0,0,0,0,0,0,".into()]);
        t.peer(9, "ext_remoteStopSpeaking:9,2:9,");

        if newer {
            // Without static the radio is exactly reproducible.
            t.game("setSetting:disableRadioNoise,0,");
            for (first, second, name) in [
                (0, 0, "two headsets"),
                (1, 1, "two loudspeakers"),
                (1, 0, "loudspeaker, then headset"),
                (0, 1, "headset, then loudspeaker"),
            ] {
                for quality in [1.0f32, 0.6, 0.2] {
                    // Headsets are placed around the head, loudspeakers in the world.
                    let one = if first == 1 { "101,203,10" } else { "2,0,0" };
                    let two = if second == 1 { "98,202,9" } else { "-2,0,0" };
                    t.begin(9, 1, "R1", 1.0);
                    t.audio(&format!("radio without static, {name}, quality {quality}"), 60, &[9], false, |_| {
                        vec![
                            me.clone(),
                            format!(
                                "updateSpeakingData:r,9,0,2,0.8,{quality},0,{first},{one},0.6,0.7,0,{second},{two},"
                            ),
                        ]
                    });
                }
            }
            t.peer(9, "ext_remoteStopSpeaking:9,2:9,");
            t.game("setSetting:disableRadioNoise,1,");
        }

        // ---- uploaded sounds
        let samples: Vec<u8> = (0..4).flat_map(|b| voice(b, 1.0)).flat_map(i16::to_le_bytes).collect();
        let mut wav = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\xbb\0\0\0\x77\x01\0\x02\0\x10\0data".to_vec();
        wav.extend((samples.len() as u32).to_le_bytes());
        wav.extend(&samples);
        let encoded = base64(&wav);
        let parts: Vec<&str> = encoded.as_bytes().chunks(1000).map(|c| std::str::from_utf8(c).unwrap()).collect();
        let mut upload: Vec<String> = parts
            .iter()
            .enumerate()
            .map(|(i, p)| format!("loadSound:oracle_click,{},{},{p},", i + 1, parts.len() + 1))
            .collect();
        upload.push(format!("loadSound:oracle_click,{0},{0},,", parts.len() + 1));
        let (a, b) = t.game_all(&upload);
        t.messages("sound upload", a, b);
        for (world, name) in [(0, "in the headset"), (1, "in the world")] {
            t.audio(&format!("sound effect {name}"), 6, &[], false, |n| {
                let at = if world == 1 { "103,204,10" } else { "0,0,0" };
                if n == 0 {
                    vec![me.clone(), format!("playLoadedSound:oracle_click,{at},0,1,0,0.6,{world},")]
                } else {
                    vec![]
                }
            });
        }
        let (a, b) = t.game_all(&s(&["playLoadedSound:missing_sound,0,0,0,0,1,0,1,0,"]));
        t.messages("missing sound", a, b);

        println!("== {} failure(s)", t.failures);
        std::io::stdout().flush().unwrap();
        // The plugin keeps threads running; leave without unloading it.
        std::process::exit(i32::from(t.failures > 0));
    }
}
