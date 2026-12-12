//! Voice mode: record the microphone (here, or on another machine over ssh), cut the sound
//! into utterances at pauses, transcribe them with a Whisper server and let an LLM correct the
//! text (spoken symbols, command names) before it is pasted into the active tab.
//!
//! Two threads: the recorder reads `arecord` and detects speech, the worker sends each
//! utterance to the servers in order. Results come back as `UserEvent::Voice`.

use std::collections::VecDeque;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use winit::event_loop::EventLoopProxy;

use crate::config::VoiceConfig;
use crate::http;
use crate::lang::{self, tr, trf};
use crate::session::{SessionId, UserEvent};

const RATE: usize = 16_000;
const FRAME_MS: usize = 30;
const FRAME: usize = RATE * FRAME_MS / 1000;
/// A pause this long ends an utterance.
const SILENCE_FRAMES: usize = 1000 / FRAME_MS;
const MAX_SAMPLES: usize = 45 * RATE;
/// Shorter sounds (clicks, coughs) are not sent to Whisper.
const MIN_SPEECH_FRAMES: usize = 250 / FRAME_MS;
/// Sound kept from before the speech was detected, so that the first syllable is not cut.
const PRE_ROLL_FRAMES: usize = 300 / FRAME_MS;
const WHISPER_TIMEOUT: Duration = Duration::from_secs(120);
const LLM_TIMEOUT: Duration = Duration::from_secs(60);

/// What the LLM is told, in the language of the rest.
fn prompt() -> &'static str {
    if lang::swedish() { include_str!("dictation_prompt_sv.txt") } else { include_str!("dictation_prompt_en.txt") }
}

/// What the tab bar shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Off,
    Listening,
    /// Someone is speaking.
    Hearing,
    /// Utterances are being transcribed.
    Working,
}

pub enum Event {
    /// Speech started (true) or ended (false).
    Hearing(bool),
    /// The UI identifies the destination when it receives the pause.
    Utterance(Vec<i16>),
    Finished,
    Text(SessionId, String),
    /// One utterance failed, or the LLM did; listening goes on.
    Error(String),
    /// Recording ended by itself, e.g. no microphone or the ssh login failed.
    Failed(String),
}

/// A running voice mode. Dropping it stops the recording.
pub struct Voice {
    jobs: mpsc::SyncSender<(SessionId, Vec<i16>)>,
    stop: Arc<AtomicBool>,
    /// Recording process, until the recorder thread has reaped it.
    pid: Arc<Mutex<Option<u32>>>,
}

impl Voice {
    /// Start recording. Events carry `generation` so that late results of a stopped
    /// voice mode can be told apart.
    pub fn start(cfg: &VoiceConfig, generation: u64, proxy: EventLoopProxy<UserEvent>) -> Voice {
        let stop = Arc::new(AtomicBool::new(false));
        let pid = Arc::new(Mutex::new(None));
        // Each utterance is at most 45 seconds. Never let a slow server starve recording.
        let (jobs, rx) = mpsc::sync_channel::<(SessionId, Vec<i16>)>(4);
        let send = move |e: Event| {
            let _ = proxy.send_event(UserEvent::Voice(generation, e));
        };
        {
            let (cfg, cancelled, notify) = (cfg.clone(), stop.clone(), send.clone());
            let worker = thread::Builder::new().name("voice-worker".into()).spawn(move || {
                for (id, samples) in rx {
                    if cancelled.load(Ordering::SeqCst) {
                        break;
                    }
                    transcribe(&cfg, id, &samples, &notify);
                    notify(Event::Finished);
                }
            });
            if let Err(e) = worker {
                send(Event::Failed(e.to_string()));
                return Voice { jobs, stop, pid };
            }
        }
        {
            let (cfg, stop, pid) = (cfg.clone(), stop.clone(), pid.clone());
            let notify = send.clone();
            let spawned = thread::Builder::new().name("voice-rec".into()).spawn(move || {
                record(&cfg, &stop, &pid, &notify);
            });
            if let Err(e) = spawned {
                send(Event::Failed(e.to_string()));
            }
        }
        Voice { jobs, stop, pid }
    }

    pub fn submit(&self, id: SessionId, samples: Vec<i16>) -> bool {
        self.jobs.try_send((id, samples)).is_ok()
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(pid) = *self.pid.lock().unwrap() {
            // SAFETY: the process has not been reaped (the recorder clears `pid` first), so
            // the pid still belongs to it.
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGTERM);
            }
        }
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The `arecord` command line, run over ssh when the microphone is on another machine.
pub fn record_command(cfg: &VoiceConfig) -> Vec<String> {
    let device = match cfg.audio_device.trim() {
        "" => "default",
        d => d,
    };
    let arecord = |device: String| {
        vec![
            "arecord".to_string(),
            "--quiet".into(),
            format!("--device={device}"),
            "--file-type=raw".into(),
            "--format=S16_LE".into(),
            format!("--rate={RATE}"),
            "--channels=1".into(),
            "-".into(),
        ]
    };
    let host: Vec<&str> = cfg.ssh_host.split_whitespace().collect();
    if host.is_empty() {
        return arecord(device.to_string());
    }
    let mut cmd: Vec<String> = ["ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=5", "-o", "ServerAliveInterval=15"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    cmd.extend(host.iter().map(|s| s.to_string()));
    cmd.push(format!("exec {}", arecord(crate::remote::shell_quote(device)).join(" ")));
    cmd
}

fn record(cfg: &VoiceConfig, stop: &AtomicBool, pid: &Mutex<Option<u32>>, send: &impl Fn(Event)) {
    let cmd = record_command(cfg);
    let child = Command::new(&cmd[0])
        .args(&cmd[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            send(Event::Failed(trf!("could not start {}: {e}", "kunde inte starta {}: {e}", cmd[0])));
            return;
        },
    };
    *pid.lock().unwrap() = Some(child.id());
    if stop.load(Ordering::SeqCst) {
        let _ = child.kill();
    }
    let mut out = child.stdout.take().expect("piped stdout");
    let mut vad = Vad::new(cfg.threshold);
    let mut buf = [0u8; FRAME * 2];
    let mut hearing = false;
    while out.read_exact(&mut buf).is_ok() && !stop.load(Ordering::SeqCst) {
        let (samples, _) = buf.as_chunks::<2>();
        let frame: Vec<i16> = samples.iter().copied().map(i16::from_le_bytes).collect();
        let done = vad.push(&frame);
        if vad.speaking != hearing {
            hearing = vad.speaking;
            send(Event::Hearing(hearing));
        }
        if let Some(samples) = done {
            send(Event::Utterance(samples));
        }
    }
    *pid.lock().unwrap() = None;
    let _ = child.kill();
    let status = child.wait();
    if stop.load(Ordering::SeqCst) {
        return;
    }
    let mut err = String::new();
    if let Some(mut s) = child.stderr.take() {
        let _ = s.read_to_string(&mut err);
    }
    let first = err.lines().map(str::trim).find(|l| !l.is_empty()).map(str::to_string);
    let code = status.ok().and_then(|s| s.code());
    send(Event::Failed(first.unwrap_or_else(|| match code {
        Some(c) => trf!("recording ended with code {c}", "inspelningen avslutades med kod {c}"),
        None => tr!("recording ended", "inspelningen avslutades").into(),
    })));
}

/// Speech detection on 30 ms frames: a frame is speech when it is louder than the threshold
/// and well above the background noise, which is followed while nobody speaks.
struct Vad {
    floor: f32,
    noise: f32,
    speaking: bool,
    loud: usize,
    speech: usize,
    silence: usize,
    pre_roll: VecDeque<Vec<i16>>,
    samples: Vec<i16>,
}

impl Vad {
    fn new(threshold: u32) -> Vad {
        let floor = threshold.max(50) as f32;
        Vad {
            floor,
            noise: floor.min(250.0),
            speaking: false,
            loud: 0,
            speech: 0,
            silence: 0,
            pre_roll: VecDeque::new(),
            samples: Vec::new(),
        }
    }

    /// Feed one frame. Returns the samples of an utterance that just ended.
    fn push(&mut self, frame: &[i16]) -> Option<Vec<i16>> {
        let rms = rms(frame);
        let threshold = self.floor.max((self.noise * 3.2).min(2500.0));
        if !self.speaking {
            self.pre_roll.push_back(frame.to_vec());
            if self.pre_roll.len() > PRE_ROLL_FRAMES {
                self.pre_roll.pop_front();
            }
            if rms >= threshold {
                self.loud += 1;
            } else {
                self.loud = 0;
                self.noise = self.noise * 0.97 + rms * 0.03;
            }
            if self.loud >= 2 {
                self.speaking = true;
                self.samples = self.pre_roll.drain(..).flatten().collect();
                self.speech = self.loud;
                self.silence = 0;
            }
            return None;
        }
        self.samples.extend_from_slice(frame);
        if rms >= self.floor.max(threshold * 0.75) {
            self.speech += 1;
            self.silence = 0;
        } else {
            self.silence += 1;
        }
        if self.silence < SILENCE_FRAMES && self.samples.len() < MAX_SAMPLES {
            return None;
        }
        let samples = std::mem::take(&mut self.samples);
        let speech = self.speech;
        self.speaking = false;
        self.loud = 0;
        self.speech = 0;
        self.silence = 0;
        (speech >= MIN_SPEECH_FRAMES).then_some(samples)
    }
}

fn rms(frame: &[i16]) -> f32 {
    if frame.is_empty() {
        return 0.0;
    }
    let sum: f64 = frame.iter().map(|&s| (s as f64) * (s as f64)).sum();
    (sum / frame.len() as f64).sqrt() as f32
}

fn wav(samples: &[i16]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&(RATE as u32).to_le_bytes());
    out.extend_from_slice(&(RATE as u32 * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

/// Whisper's usual inventions on noise, from the subtitles it was trained on.
fn is_hallucination(text: &str) -> bool {
    let t: String = text.to_lowercase().chars().filter(|c| c.is_alphanumeric() || *c == ' ' || *c == '.').collect();
    let t = t.trim().trim_end_matches('.');
    const WHOLE: &[&str] = &[
        "tack för att du tittade",
        "tack för att ni tittade",
        "tack för att du har tittat",
        "tack för att ni har tittat",
        "thank you for watching",
        "thanks for watching",
    ];
    const PARTS: &[&str] = &["amara.org", "svensktextning", "btistudios", "textning stina hedin"];
    WHOLE.contains(&t) || PARTS.iter().any(|p| t.contains(p))
}

fn transcribe(cfg: &VoiceConfig, id: SessionId, samples: &[i16], send: &impl Fn(Event)) {
    let llm = !cfg.llm_url.trim().is_empty();
    let text = match whisper(&cfg.whisper_url, samples, !llm) {
        Ok(t) => t,
        Err(e) => return send(Event::Error(format!("Whisper: {e}"))),
    };
    let text = text.trim();
    if text.is_empty() || is_hallucination(text) {
        return;
    }
    if !llm {
        return send(Event::Text(id, text.to_string()));
    }
    match correct(cfg, text) {
        // An answer much longer than the text means the model replied instead of correcting.
        Ok(fixed) if !fixed.trim().is_empty() && fixed.len() <= text.len() * 2 + 40 => {
            send(Event::Text(id, fixed.trim().to_string()))
        },
        Ok(_) => send(Event::Text(id, text.to_string())),
        Err(e) => {
            send(Event::Text(id, text.to_string()));
            send(Event::Error(format!("LLM: {e}")));
        },
    }
}

/// Transcribe with the Whisper server. `symbols` lets the server turn spoken symbols into
/// characters itself (used when no LLM of our own is configured).
fn whisper(url: &str, samples: &[i16], symbols: bool) -> Result<String, String> {
    let audio = wav(samples);
    let fields = [("response_format", "json"), ("symbols", if symbols { "true" } else { "false" })];
    let (content_type, body) = http::multipart(&fields, ("file", "speech.wav", "audio/wav", &audio));
    let (status, body) = http::post(url, &content_type, &body, WHISPER_TIMEOUT)?;
    let body = String::from_utf8_lossy(&body);
    if status != 200 {
        return Err(trf!("answered {status}: {}", "svarade {status}: {}", short(&body)));
    }
    let v: Value =
        serde_json::from_str(&body).map_err(|_| trf!("unexpected answer: {}", "oväntat svar: {}", short(&body),))?;
    Ok(v.get("text").and_then(Value::as_str).unwrap_or_default().to_string())
}

/// Let the LLM correct the transcription (OpenAI-compatible chat completions).
fn correct(cfg: &VoiceConfig, text: &str) -> Result<String, String> {
    let mut req = json!({
        "messages": [
            {"role": "system", "content": prompt()},
            {"role": "user", "content": text},
        ],
        "temperature": 0,
        "max_tokens": 2000,
        "chat_template_kwargs": {"enable_thinking": false},
        "response_format": {
            "type": "json_schema",
            "json_schema": {
                "name": "dictation",
                "strict": true,
                "schema": {
                    "type": "object",
                    "properties": {"text": {"type": "string"}},
                    "required": ["text"],
                    "additionalProperties": false,
                },
            },
        },
    });
    if !cfg.llm_model.trim().is_empty() {
        req["model"] = json!(cfg.llm_model.trim());
    }
    let (status, body) = http::post(&cfg.llm_url, "application/json", req.to_string().as_bytes(), LLM_TIMEOUT)?;
    let body = String::from_utf8_lossy(&body);
    if status != 200 {
        return Err(trf!("answered {status}: {}", "svarade {status}: {}", short(&body)));
    }
    let v: Value =
        serde_json::from_str(&body).map_err(|_| trf!("unexpected answer: {}", "oväntat svar: {}", short(&body),))?;
    let content = v
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .ok_or_else(|| trf!("unexpected answer: {}", "oväntat svar: {}", short(&body)))?;
    // A server that ignores `response_format` answers with the text itself.
    Ok(match serde_json::from_str::<Value>(content) {
        Ok(v) => v.get("text").and_then(Value::as_str).unwrap_or_default().to_string(),
        Err(_) => content.to_string(),
    })
}

fn short(s: &str) -> String {
    let s = s.trim();
    let mut out: String = s.chars().take(120).collect();
    if out.len() < s.len() {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(frames: usize, amp: i16) -> Vec<Vec<i16>> {
        (0..frames)
            .map(|f| (0..FRAME).map(|i| if (f * FRAME + i).is_multiple_of(2) { amp } else { -amp }).collect())
            .collect()
    }

    #[test]
    fn cuts_utterances_at_pauses() {
        let mut vad = Vad::new(500);
        let mut out = Vec::new();
        let input: Vec<Vec<i16>> =
            [tone(20, 20), tone(30, 3000), tone(SILENCE_FRAMES + 2, 20), tone(3, 3000), tone(SILENCE_FRAMES + 2, 20)]
                .concat();
        for f in &input {
            out.extend(vad.push(f));
        }
        // The long sound is an utterance with the pre-roll in front; the short click is dropped.
        assert_eq!(out.len(), 1);
        let n = out[0].len() / FRAME;
        assert!((30 + SILENCE_FRAMES..=30 + SILENCE_FRAMES + PRE_ROLL_FRAMES + 1).contains(&n), "{n} frames");
        assert!(!vad.speaking);
    }

    #[test]
    fn builds_commands() {
        let mut cfg = VoiceConfig { audio_device: "plughw:1,0".into(), ..VoiceConfig::default() };
        assert_eq!(record_command(&cfg)[..3], ["arecord", "--quiet", "--device=plughw:1,0"]);
        cfg.ssh_host = "-p 2222 me@desk".into();
        let cmd = record_command(&cfg);
        assert_eq!(cmd[0], "ssh");
        assert_eq!(cmd[cmd.len() - 3..cmd.len() - 1], ["2222", "me@desk"]);
        assert!(cmd.last().unwrap().starts_with("exec arecord --quiet --device='plughw:1,0' "));
    }

    #[test]
    fn wav_header() {
        let w = wav(&[1, -1]);
        assert_eq!(w.len(), 48);
        assert_eq!(&w[..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(w[40..44].try_into().unwrap()), 4);
    }

    #[test]
    fn drops_hallucinations() {
        assert!(is_hallucination("Tack för att du tittade!"));
        assert!(is_hallucination("Textning Stina Hedin www.btistudios.com"));
        assert!(!is_hallucination("Lägg till undertexter i videon."));
        assert!(!is_hallucination("Tack för hjälpen."));
    }
}
