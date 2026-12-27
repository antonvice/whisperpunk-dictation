//! Handy's Nemotron backend, isolated from the S1 runner's different GGML build.
use std::io::{BufRead, Write};
use transcribe_cpp::{Model, RunOptions, Session, StreamOptions, Transcript};
mod language;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
fn send(result: Result<serde_json::Value>) -> Result<()> {
    println!(
        "{}",
        result.unwrap_or_else(|e| serde_json::json!({"error":e.to_string()}))
    );
    std::io::stdout().flush()?;
    Ok(())
}
fn ready(model: &Model) -> serde_json::Value {
    serde_json::json!({"ready":true,"pcm16":true,"backend":model.backend(),"streaming":model.capabilities().supports_streaming})
}
fn pcm(value: &serde_json::Value) -> Result<Vec<f32>> {
    if let Some(encoded) = value["pcm16"].as_str() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let bytes = STANDARD.decode(encoded)?;
        if bytes.len() % 2 != 0 || bytes.len() > 2 * 16_000 * 32 {
            return Err("Invalid Live audio".into());
        }
        return Ok(bytes.chunks_exact(2)
            .map(|pair| i16::from_le_bytes([pair[0], pair[1]]) as f32 / 32768.0)
            .collect());
    }
    let Some(path) = value["path"].as_str() else {
        return Ok(Vec::new());
    };
    let reader = hound::WavReader::open(path)?;
    let spec = reader.spec();
    if spec.channels != 1 || spec.sample_rate != 16000 || spec.bits_per_sample != 16 {
        return Err("Expected 16 kHz mono PCM16".into());
    }
    Ok(reader
        .into_samples::<i16>()
        .map(|s| s.map(|v| v as f32 / 32768.0))
        .collect::<std::result::Result<Vec<_>, _>>()?)
}
fn decoded(output: Transcript) -> language::Decoded {
    let scores: Vec<_> = output
        .tokens
        .iter()
        .map(|token| token.p)
        .filter(|p| p.is_finite())
        .collect();
    language::Decoded {
        text: output.text,
        raw: output.raw_text,
        confidence: (!scores.is_empty()).then(|| scores.iter().sum::<f32>() / scores.len() as f32),
    }
}

// A forced acoustic hint can occasionally label a whole Spanish sentence
// English. Only veto clear contrary evidence; short commands, names and
// inconclusive text guesses are decided by the acoustic decoder.
fn clearly_foreign(text: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::process::{Command, Stdio};
        if text.split_whitespace().take(4).count() < 4 {
            return false;
        }
        let check = || -> Option<bool> {
            let helper = std::env::current_exe()
                .ok()?
                .with_file_name("whisperpunk-actions");
            let mut child = Command::new(helper)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .ok()?;
            let request = serde_json::json!({"kind":"speech_languages","phrases":[text]});
            writeln!(child.stdin.take()?, "{request}").ok()?;
            let output = child.wait_with_output().ok()?;
            let result: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
            Some(
                result["scores"][0]
                    .as_object()?
                    .iter()
                    .any(|(lang, score)| {
                        lang != "en" && lang != "ru" && score.as_f64().unwrap_or_default() >= 0.90
                    }),
            )
        };
        return check().unwrap_or(false);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = text;
        false
    }
}
fn recognize(
    session: &mut Session,
    audio: &[f32],
    policy: &str,
    mut first: Option<Transcript>,
) -> Result<serde_json::Value> {
    let incremental = first.is_some();
    let (mut passes, mut encode_ms, mut decode_ms) = (0, 0.0, 0.0);
    let result = language::recognize(policy, |hint| {
        passes += 1;
        let output = match first.take() {
            Some(output) => output,
            None => session
                .run(
                    audio,
                    &RunOptions {
                        language: hint.map(str::to_owned),
                        ..Default::default()
                    },
                )
                .map_err(|e| e.to_string())?,
        };
        encode_ms += output.timings.encode_ms;
        decode_ms += output.timings.decode_ms;
        Ok(decoded(output))
    })?;
    if clearly_foreign(&result.text) {
        return Err("Could not recognize English or Russian. Please try again.".into());
    }
    Ok(
        serde_json::json!({"text":result.text.trim(),"language_mode":policy,"decode_passes":passes,"streaming":incremental,"encode_ms":encode_ms,"decode_ms":decode_ms}),
    )
}

// Keep one native stream alive across requests. The caller sends only new PCM;
// finalize drains its existing caches instead of decoding the whole take again.
fn stream_requests(
    model: &Model,
    session: &mut Session,
    begin: &serde_json::Value,
    input: &mut impl Iterator<Item = std::io::Result<String>>,
) -> Result<()> {
    let policy = begin["language"].as_str().unwrap_or("en_ru");
    let options = RunOptions {
        language: language::hint(policy)?.map(str::to_owned),
        ..Default::default()
    };
    // Retain the model's default lookahead, including its accuracy setting.
    let mut stream = session.stream(&options, &StreamOptions::default())?;
    let mut audio = Vec::new();
    send(Ok(ready(model)))?;
    for line in input {
        let value: serde_json::Value = serde_json::from_str(&line?)?;
        let op = value["op"].as_str().unwrap_or("");
        if op == "reset" {
            return send(Ok(ready(model)));
        }
        if op.is_empty() && (value["path"].is_null() && value["pcm16"].is_null()) {
            send(Ok(ready(model)))?;
            continue;
        }
        if !["feed", "finish"].contains(&op) {
            return Err("Finish or reset the active speech stream first".into());
        }
        let chunk = pcm(&value)?;
        let fed_samples = chunk.len();
        if audio.len() + fed_samples > 16_000 * 120 {
            return Err("Speech stream exceeded the recording limit".into());
        }
        if !chunk.is_empty() {
            stream.feed(&chunk)?;
            audio.extend(chunk);
        }
        if op == "finish" {
            stream.finalize()?;
            let output = stream.snapshot();
            drop(stream);
            // EN/RU policy still validates the final result. Only a disallowed
            // auto-language guess needs the existing forced-language retries.
            let mut result = recognize(session, &audio, policy, Some(output))?;
            result["fed_samples"] = fed_samples.into();
            result["total_samples"] = audio.len().into();
            return send(Ok(result));
        }
        let output = decoded(stream.snapshot());
        let draft = language::preview(policy, &output);
        let text = if clearly_foreign(&draft) { "" } else { &draft };
        send(Ok(
            serde_json::json!({"text":text,"streaming":true,"fed_samples":fed_samples,"total_samples":audio.len()}),
        ))?;
    }
    Ok(())
}

fn run() -> Result<()> {
    std::env::set_var("GGML_METAL_NO_RESIDENCY", "1");
    transcribe_cpp::init_logging();
    transcribe_cpp::init_backends_default()?;
    let path = std::env::args().nth(1).ok_or("Model path required")?;
    let model = Model::load(path)?;
    let mut session = model.session()?;
    let stdin = std::io::stdin();
    let mut input = stdin.lock().lines();
    while let Some(line) = input.next() {
        let request: Result<serde_json::Value> = line
            .map_err(Into::into)
            .and_then(|line| serde_json::from_str(&line).map_err(Into::into));
        match request {
            Ok(value) if value["op"] == "begin" => {
                if let Err(error) = stream_requests(&model, &mut session, &value, &mut input) {
                    send(Err(error))?;
                }
            }
            value => send(value.and_then(|value| {
                if value["op"] == "reset" || (value["path"].is_null() && value["pcm16"].is_null()) {
                    return Ok(ready(&model));
                }
                if !value["op"].is_null() {
                    return Err("No active speech stream".into());
                }
                let audio = pcm(&value)?;
                if audio.is_empty() {
                    return Ok(serde_json::json!({"text":""}));
                }
                let mut result = recognize(
                    &mut session,
                    &audio,
                    value["language"].as_str().unwrap_or("en_ru"),
                    None,
                )?;
                result["backend"] = model.backend().into();
                Ok(result)
            }))?,
        }
    }
    Ok(())
}
