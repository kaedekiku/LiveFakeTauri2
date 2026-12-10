use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::sync::Mutex;

#[derive(Debug, thiserror::Error)]
pub enum TtsError {
    #[error("SAPI error: {0}")]
    Sapi(String),
    #[error("Bouyomi error: {0}")]
    Bouyomi(String),
    #[error("VOICEVOX error: {0}")]
    Voicevox(String),
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("HTTP error: {0}")]
    Http(String),
    #[error("Not supported on this platform")]
    NotSupported,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceInfo {
    pub index: u32,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all(serialize = "camelCase", deserialize = "snake_case"))]
pub struct VoicevoxSpeaker {
    pub name: String,
    pub speaker_uuid: String,
    pub styles: Vec<VoicevoxStyle>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoicevoxStyle {
    pub name: String,
    pub id: i32,
}

/// TTS read queue item
#[derive(Debug, Clone)]
pub struct TtsQueueItem {
    pub response_no: u32,
    pub text: String,
}

/// Global TTS queue for managing read-aloud
pub struct TtsQueue {
    items: Vec<TtsQueueItem>,
    current_index: usize,
    is_speaking: bool,
}

impl TtsQueue {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            current_index: 0,
            is_speaking: false,
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.current_index = 0;
        self.is_speaking = false;
    }

    pub fn set_items(&mut self, items: Vec<TtsQueueItem>) {
        self.items = items;
        self.current_index = 0;
        self.is_speaking = true;
    }

    pub fn next_item(&mut self) -> Option<TtsQueueItem> {
        if self.current_index < self.items.len() {
            let item = self.items[self.current_index].clone();
            self.current_index += 1;
            Some(item)
        } else {
            self.is_speaking = false;
            None
        }
    }

    pub fn append(&mut self, items: Vec<TtsQueueItem>) {
        self.items.extend(items);
    }

    pub fn is_speaking(&self) -> bool {
        self.is_speaking
    }
}

impl Default for TtsQueue {
    fn default() -> Self {
        Self::new()
    }
}

/// Lazy-initialized global TTS queue
pub fn tts_queue() -> &'static Arc<Mutex<TtsQueue>> {
    use std::sync::OnceLock;
    static QUEUE: OnceLock<Arc<Mutex<TtsQueue>>> = OnceLock::new();
    QUEUE.get_or_init(|| Arc::new(Mutex::new(TtsQueue::new())))
}

/// Truncate text based on max_read_length setting (0 = unlimited)
pub fn truncate_text(text: &str, max_read_length: u32) -> String {
    if max_read_length == 0 {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() as u32 <= max_read_length {
        text.to_string()
    } else {
        chars[..max_read_length as usize].iter().collect()
    }
}

// ===== SAPI (Windows only) =====

#[cfg(target_os = "windows")]
pub fn sapi_list_voices() -> Result<Vec<VoiceInfo>, TtsError> {
    use windows::Win32::Media::Speech::*;
    use windows::Win32::System::Com::*;
    use windows::core::*;

    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(|e| TtsError::Sapi(format!("CoInitializeEx: {}", e)))?;

        let cat: ISpObjectTokenCategory = CoCreateInstance(&SpObjectTokenCategory, None, CLSCTX_ALL)
            .map_err(|e| TtsError::Sapi(format!("CoCreateInstance category: {}", e)))?;
        cat.SetId(&HSTRING::from("HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Speech\\Voices"), false)
            .map_err(|e| TtsError::Sapi(format!("SetId: {}", e)))?;

        let tokens = cat
            .EnumTokens(None, None)
            .map_err(|e| TtsError::Sapi(format!("EnumTokens: {}", e)))?;

        let mut count: u32 = 0;
        tokens
            .GetCount(&mut count)
            .map_err(|e| TtsError::Sapi(format!("GetCount: {}", e)))?;

        let mut voices = Vec::new();
        for i in 0..count {
            let token: ISpObjectToken = tokens
                .Item(i)
                .map_err(|e| TtsError::Sapi(format!("Item: {}", e)))?;
            let name = token.GetStringValue(None)
                .ok()
                .and_then(|s| s.to_string().ok())
                .unwrap_or_else(|| format!("Voice {}", i));
            voices.push(VoiceInfo { index: i, name });
        }

        CoUninitialize();
        Ok(voices)
    }
}

#[cfg(not(target_os = "windows"))]
pub fn sapi_list_voices() -> Result<Vec<VoiceInfo>, TtsError> {
    Err(TtsError::NotSupported)
}

// SAPI の読み上げは専用の常駐スレッド (1本) 上でのみ行う。COM の音声オブジェクト (ISpVoice) は
// 作成したスレッド以外から直接呼び出せない (アパートメント制約) ため、読み上げ・停止の両方を
// 必ず同じスレッドから実行する必要がある。設計:
//   - 常駐スレッドが ISpVoice を1つだけ作成し、使い回す (呼び出しのたびに作り直さない)
//   - 読み上げ要求はチャネル経由でこのスレッドに渡し、完了 (自然終了 or 停止による中断) まで
//     呼び出し元 (Tauri コマンド) をブロックして待たせる。フロント側から見た「読み終わるまで待つ」
//     という挙動 (新着レスの逐次読み上げに必要) は変えない
//   - 停止は `SAPI_STOP_REQUESTED` フラグを立てるだけ。実際の中断 (Speak を購入フラグ付きで
//     呼び直す) は常駐スレッド自身がポーリング中に検知して行うので、COM のスレッド制約に触れない
#[cfg(target_os = "windows")]
static SAPI_STOP_REQUESTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(target_os = "windows")]
struct SapiSpeakRequest {
    text: String,
    voice_index: u32,
    rate: i32,
    volume: u32,
    resp: std::sync::mpsc::Sender<Result<(), TtsError>>,
}

#[cfg(target_os = "windows")]
fn sapi_worker_sender() -> &'static std::sync::mpsc::Sender<SapiSpeakRequest> {
    use std::sync::OnceLock;
    static SENDER: OnceLock<std::sync::mpsc::Sender<SapiSpeakRequest>> = OnceLock::new();
    SENDER.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<SapiSpeakRequest>();
        // panic しても呼び出し元を永久に待たせない (send/recv が失敗として返る) よう、
        // Builder 経由で spawn し、万一パニックしてもプロセス全体は道連れにしない
        let spawn_result = std::thread::Builder::new()
            .name("sapi-worker".to_string())
            .spawn(move || sapi_worker_loop(rx));
        if let Err(e) = spawn_result {
            eprintln!("SAPI worker thread failed to start: {e}");
        }
        tx
    })
}

#[cfg(target_os = "windows")]
fn sapi_worker_loop(rx: std::sync::mpsc::Receiver<SapiSpeakRequest>) {
    use windows::Win32::Media::Speech::*;
    use windows::Win32::System::Com::*;

    let init_ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
    if !init_ok {
        for req in rx {
            let _ = req
                .resp
                .send(Err(TtsError::Sapi("CoInitializeEx failed in SAPI worker thread".to_string())));
        }
        return;
    }
    let voice: ISpVoice = match unsafe { CoCreateInstance(&SpVoice, None, CLSCTX_ALL) } {
        Ok(v) => v,
        Err(e) => {
            for req in rx {
                let _ = req
                    .resp
                    .send(Err(TtsError::Sapi(format!("CoCreateInstance: {e}"))));
            }
            unsafe { CoUninitialize() };
            return;
        }
    };

    for req in rx {
        // 万一 SAPI 呼び出し中にパニックしても、常駐スレッドを落とさず・応答も必ず返す
        // (これが無いと以後の全ての読み上げ要求が永久に応答待ちになってしまう)
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            sapi_speak_interruptible(&voice, &req.text, req.voice_index, req.rate, req.volume)
        }))
        .unwrap_or_else(|_| Err(TtsError::Sapi("SAPI worker panicked while speaking".to_string())));
        let _ = req.resp.send(result);
    }
    unsafe { CoUninitialize() };
}

/// 1件のテキストを読み上げる。`SPF_ASYNC` で発話を開始した後、短い間隔でポーリングして
/// 終了 (自然終了 or `SAPI_STOP_REQUESTED` による中断) を待つ。中断時は同じスレッドから
/// 購入フラグ付きで `Speak` を呼び直すことで、COM のスレッド制約に触れずに即座に停止できる。
#[cfg(target_os = "windows")]
fn sapi_speak_interruptible(
    voice: &windows::Win32::Media::Speech::ISpVoice,
    text: &str,
    voice_index: u32,
    rate: i32,
    volume: u32,
) -> Result<(), TtsError> {
    use windows::Win32::Media::Speech::*;
    use windows::Win32::System::Com::*;
    use windows::core::*;

    // 前回の発話が自然終了した後に残っている可能性のある古い停止フラグは、
    // 新しい発話の開始時にクリアする (無関係な次の読み上げを巻き込んで止めないため)
    SAPI_STOP_REQUESTED.store(false, std::sync::atomic::Ordering::SeqCst);

    unsafe {
        let cat: ISpObjectTokenCategory = CoCreateInstance(&SpObjectTokenCategory, None, CLSCTX_ALL)
            .map_err(|e| TtsError::Sapi(format!("CoCreateInstance category: {}", e)))?;
        cat.SetId(&HSTRING::from("HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Speech\\Voices"), false)
            .map_err(|e| TtsError::Sapi(format!("SetId: {}", e)))?;
        let tokens = cat
            .EnumTokens(None, None)
            .map_err(|e| TtsError::Sapi(format!("EnumTokens: {}", e)))?;
        let mut count: u32 = 0;
        tokens
            .GetCount(&mut count)
            .map_err(|e| TtsError::Sapi(format!("GetCount: {}", e)))?;

        if voice_index < count {
            let token: ISpObjectToken = tokens
                .Item(voice_index)
                .map_err(|e| TtsError::Sapi(format!("Item: {}", e)))?;
            voice
                .SetVoice(&token)
                .map_err(|e| TtsError::Sapi(format!("SetVoice: {}", e)))?;
        }

        voice
            .SetRate(rate)
            .map_err(|e| TtsError::Sapi(format!("SetRate: {}", e)))?;
        voice
            .SetVolume(volume as u16)
            .map_err(|e| TtsError::Sapi(format!("SetVolume: {}", e)))?;

        let text_wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        // SPF_IS_NOT_XML: 本文は掲示板・チャットの文なので、「<」で始まっても SAPI の指示 (音量・速さ・声・無音など) として読ませない
        voice
            .Speak(
                PCWSTR(text_wide.as_ptr()),
                (SPF_PURGEBEFORESPEAK.0 | SPF_ASYNC.0 | SPF_IS_NOT_XML.0) as u32,
                None,
            )
            .map_err(|e| TtsError::Sapi(format!("Speak: {}", e)))?;

        loop {
            if SAPI_STOP_REQUESTED.swap(false, std::sync::atomic::Ordering::SeqCst) {
                let empty: Vec<u16> = vec![0];
                // 同じスレッド・同じ音声オブジェクトからの呼び出しなので COM のスレッド制約に触れない
                let _ = voice.Speak(PCWSTR(empty.as_ptr()), SPF_PURGEBEFORESPEAK.0 as u32, None);
                break;
            }
            // 状態確認の前に必ず一度スリープする (sleep してから確認、の順を守る)。
            // Speak() 呼び出し直後は SAPI エンジンが「話し始めた」状態にまだ遷移していないことがあり、
            // 間を置かずに GetStatus すると dwRunningState が更新前 (終了扱い) のまま読めてしまう。
            // これを先に確認してしまうと、複数レスを連続で読み上げる際に「まだ話し始めていないのに
            // 終わったと誤判定 → 次のレスが購入フラグ付きで割り込み」を繰り返し、結果として
            // 最後の1件しか実際には再生されない (それより前は全て一瞬で打ち切られる) 不具合になる。
            std::thread::sleep(std::time::Duration::from_millis(30));
            let mut status = SPVOICESTATUS::default();
            voice
                .GetStatus(&mut status, std::ptr::null_mut())
                .map_err(|e| TtsError::Sapi(format!("GetStatus: {}", e)))?;
            if status.dwRunningState != SPRS_IS_SPEAKING.0 as u32 {
                break;
            }
        }
        // text_wide はここまで生きている必要がある (Speak が SPF_ASYNC で戻った後も
        // エンジンが参照し続ける可能性があるため、ポーリングループが終わるまで保持する)
        drop(text_wide);
    }
    Ok(())
}

#[cfg(target_os = "windows")]
pub fn sapi_speak(text: &str, voice_index: u32, rate: i32, volume: u32) -> Result<(), TtsError> {
    let (resp_tx, resp_rx) = std::sync::mpsc::channel();
    sapi_worker_sender()
        .send(SapiSpeakRequest {
            text: text.to_string(),
            voice_index,
            rate,
            volume,
            resp: resp_tx,
        })
        .map_err(|_| TtsError::Sapi("SAPI worker thread is not available".to_string()))?;
    resp_rx
        .recv()
        .map_err(|_| TtsError::Sapi("SAPI worker thread stopped responding".to_string()))?
}

#[cfg(not(target_os = "windows"))]
pub fn sapi_speak(_text: &str, _voice_index: u32, _rate: i32, _volume: u32) -> Result<(), TtsError> {
    Err(TtsError::NotSupported)
}

/// 読み上げ中断の要求を出す。実際の中断は常駐スレッド (`sapi_speak_interruptible`) が
/// ポーリング中に検知して行うため、この関数自体は COM を一切呼ばず即座に返る。
#[cfg(target_os = "windows")]
pub fn sapi_stop() -> Result<(), TtsError> {
    SAPI_STOP_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn sapi_stop() -> Result<(), TtsError> {
    Err(TtsError::NotSupported)
}

// ===== Bouyomichan (RemoteTalk.exe) =====

/// Speak via bouyomichan's RemoteTalk.exe
/// Security: null bytes removed, 2000 char limit, filename verified
pub fn bouyomi_speak(
    remote_talk_path: &str,
    text: &str,
    speed: i32,
    tone: i32,
    volume: i32,
    voice: i32,
) -> Result<(), TtsError> {
    check_remote_talk_path(remote_talk_path)?;

    // Sanitize text: remove null bytes, limit to 2000 chars
    let sanitized: String = text.replace('\0', "");
    let truncated: String = sanitized.chars().take(2000).collect();

    // RemoteTalk.exe uses positional arguments:
    //   RemoteTalk /T [text] [speed] [tone] [volume] [voice]
    //   speed: -1=default, 50~300
    //   tone:  -1=default, 50~200
    //   volume: -1=default, 0~100
    //   voice: 0=default, 1~8=built-in, 9+=SAPI
    let args = vec!["/T".to_string(), truncated, speed.to_string(), tone.to_string(), volume.to_string(), voice.to_string()];
    let mut st = BOUYOMI.lock().unwrap_or_else(|e| e.into_inner());
    if st.stopping {
        // 止めている途中に頼まれた分は、止め終わってから渡す (止める指示に巻き込まれて消えないように)
        st.pending.push((remote_talk_path.to_string(), args));
        return Ok(());
    }
    st.talk(remote_talk_path, &args)
}

/// RemoteTalk.exe の場所か (ファイル名を確かめる。別のプログラムを起動させないため)
fn check_remote_talk_path(remote_talk_path: &str) -> Result<(), TtsError> {
    let path = std::path::Path::new(remote_talk_path);
    let file_name = path
        .file_name()
        .and_then(|f| f.to_str())
        .unwrap_or("");
    if !file_name.eq_ignore_ascii_case("RemoteTalk.exe") {
        return Err(TtsError::Bouyomi(
            "Invalid path: must point to RemoteTalk.exe".to_string(),
        ));
    }
    if !path.exists() {
        return Err(TtsError::Bouyomi(format!(
            "RemoteTalk.exe not found: {}",
            remote_talk_path
        )));
    }
    Ok(())
}

fn spawn_remote_talk(remote_talk_path: &str, args: &[String]) -> Result<std::process::Child, TtsError> {
    let mut cmd = std::process::Command::new(remote_talk_path);
    cmd.args(args);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.spawn().map_err(|e| TtsError::Bouyomi(format!("Failed to start RemoteTalk.exe: {}", e)))
}

/// 棒読みちゃんへ渡したものの覚え (止めるときに使う)
struct BouyomiState {
    /// 最後に止めてから文章を渡した RemoteTalk.exe の場所 (渡していなければ None。
    /// LiveFake が何も渡していないのに、ほかのソフトが棒読みちゃんに頼んだ分を止めないため)
    path: Option<String>,
    /// 文章を渡している途中の RemoteTalk.exe (終わったものは外す)
    children: Vec<std::process::Child>,
    /// 止めている途中か
    stopping: bool,
    /// 止めている途中に頼まれた分 (場所と引数)
    pending: Vec<(String, Vec<String>)>,
}

impl BouyomiState {
    fn talk(&mut self, remote_talk_path: &str, args: &[String]) -> Result<(), TtsError> {
        self.children.retain_mut(|c| !matches!(c.try_wait(), Ok(Some(_))));
        let child = spawn_remote_talk(remote_talk_path, args)?;
        self.children.push(child);
        self.path = Some(remote_talk_path.to_string());
        Ok(())
    }
}

static BOUYOMI: std::sync::Mutex<BouyomiState> = std::sync::Mutex::new(BouyomiState { path: None, children: Vec::new(), stopping: false, pending: Vec::new() });

/// プロセスが終わるのを、期限まで待つ (終わったら true)
fn wait_until(child: &mut std::process::Child, deadline: std::time::Instant) -> bool {
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(10)),
            _ => return false,
        }
    }
}

/// 棒読みちゃんにすでに渡した文章を止める (LiveFake の停止・緊急停止に合わせる)。
/// 最後に止めてから何も渡していなければ、何もしない (false)。止める指示を送ったら true。
/// 棒読みちゃんの待ち行列は1つなので、ほかのソフトが頼んだ分も一緒に止まる
pub fn bouyomi_stop() -> Result<bool, TtsError> {
    use std::time::{Duration, Instant};
    let (path, mut children) = {
        let mut st = BOUYOMI.lock().unwrap_or_else(|e| e.into_inner());
        let Some(path) = st.path.take() else { return Ok(false) };
        st.stopping = true;
        (path, std::mem::take(&mut st.children))
    };
    // 渡している途中の分が棒読みちゃんに届くのを待つ (届く前に取り消すと、取り消しのあとに届いて読まれる)。
    // 待っても終わらないものは、渡すのをやめさせる
    let deadline = Instant::now() + Duration::from_millis(1500);
    for c in &mut children {
        if !wait_until(c, deadline) {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
    // 残りを全部取り消してから、今読んでいる行を飛ばす (逆の順だと、飛ばした次の行が読まれ始める)
    let mut result = Ok(true);
    for cmd in ["/Clear", "/Skip"] {
        match spawn_remote_talk(&path, &[cmd.to_string()]) {
            Ok(mut c) => {
                if !wait_until(&mut c, Instant::now() + Duration::from_secs(2)) {
                    let _ = c.kill();
                    let _ = c.wait();
                    result = Err(TtsError::Bouyomi(format!("RemoteTalk.exe {cmd} did not finish")));
                }
            }
            Err(e) => result = Err(e),
        }
    }
    // 止めている途中に頼まれた分を、ここで渡す
    let mut st = BOUYOMI.lock().unwrap_or_else(|e| e.into_inner());
    st.stopping = false;
    for (p, args) in std::mem::take(&mut st.pending) {
        let _ = st.talk(&p, &args);
    }
    result
}

// ===== VOICEVOX (HTTP API) =====

/// Get VOICEVOX speakers list
pub async fn voicevox_get_speakers(
    endpoint: &str,
) -> Result<Vec<VoicevoxSpeaker>, TtsError> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|e| TtsError::Http(e.to_string()))?;

    let url = format!("{}/speakers", endpoint.trim_end_matches('/'));
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| TtsError::Http(format!("GET /speakers: {}", e)))?;

    if !resp.status().is_success() {
        return Err(TtsError::Voicevox(format!(
            "GET /speakers returned {}",
            resp.status()
        )));
    }

    let speakers: Vec<VoicevoxSpeaker> = resp
        .json()
        .await
        .map_err(|e| TtsError::Http(format!("parse speakers: {}", e)))?;

    Ok(speakers)
}

/// Speak text via VOICEVOX HTTP API (audio_query → synthesis → play)
pub async fn voicevox_speak(
    endpoint: &str,
    text: &str,
    speaker_id: i32,
    speed_scale: f64,
    pitch_scale: f64,
    intonation_scale: f64,
    volume_scale: f64,
) -> Result<Vec<u8>, TtsError> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| TtsError::Http(e.to_string()))?;

    let base = endpoint.trim_end_matches('/');

    // Step 1: audio_query
    let query_url = format!("{}/audio_query?text={}&speaker={}", base, urlencoding(text), speaker_id);
    let query_resp = client
        .post(&query_url)
        .send()
        .await
        .map_err(|e| TtsError::Http(format!("POST /audio_query: {}", e)))?;

    if !query_resp.status().is_success() {
        return Err(TtsError::Voicevox(format!(
            "POST /audio_query returned {}",
            query_resp.status()
        )));
    }

    let mut query: serde_json::Value = query_resp
        .json()
        .await
        .map_err(|e| TtsError::Http(format!("parse audio_query: {}", e)))?;

    // Apply user params
    if let Some(obj) = query.as_object_mut() {
        obj.insert("speedScale".to_string(), serde_json::json!(speed_scale));
        obj.insert("pitchScale".to_string(), serde_json::json!(pitch_scale));
        obj.insert("intonationScale".to_string(), serde_json::json!(intonation_scale));
        obj.insert("volumeScale".to_string(), serde_json::json!(volume_scale));
    }

    // Step 2: synthesis
    let synth_url = format!("{}/synthesis?speaker={}", base, speaker_id);
    let synth_resp = client
        .post(&synth_url)
        .header("Content-Type", "application/json")
        .body(query.to_string())
        .send()
        .await
        .map_err(|e| TtsError::Http(format!("POST /synthesis: {}", e)))?;

    if !synth_resp.status().is_success() {
        return Err(TtsError::Voicevox(format!(
            "POST /synthesis returned {}",
            synth_resp.status()
        )));
    }

    let wav_bytes = synth_resp
        .bytes()
        .await
        .map_err(|e| TtsError::Http(format!("read wav: {}", e)))?;

    Ok(wav_bytes.to_vec())
}

/// Play WAV bytes via Win32 PlaySoundW (Windows only).
/// メモリ上の WAV をそのまま同期再生する (再生が終わるまでブロック)。
/// 以前は %TEMP% に一時ファイルを書いていたが、AppData 配下にファイルを作らないため SND_MEMORY を使う。
#[cfg(windows)]
pub fn play_wav_from_bytes(wav: &[u8]) -> Result<(), TtsError> {
    use windows::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT, SND_SYNC};
    use windows::core::PCWSTR;

    // SND_MEMORY のときは第1引数に WAV データ (RIFF ヘッダ付き) の先頭アドレスを渡す。
    // SND_SYNC なので再生が終わるまで戻らず、その間 `wav` は借用されたまま有効。
    unsafe {
        let _ = PlaySoundW(PCWSTR(wav.as_ptr() as *const u16), None, SND_SYNC | SND_MEMORY | SND_NODEFAULT);
    }

    Ok(())
}

#[cfg(not(windows))]
pub fn play_wav_from_bytes(_wav: &[u8]) -> Result<(), TtsError> {
    Err(TtsError::NotSupported)
}

/// WAV の再生にかかる時間 (RIFF/WAVE の fmt の byte rate と data の大きさから求める)。形が違えば None
pub fn wav_duration(wav: &[u8]) -> Option<std::time::Duration> {
    if wav.len() < 12 || &wav[0..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
        return None;
    }
    let mut pos = 12usize;
    let mut byte_rate = 0u32;
    while pos.checked_add(8)? <= wav.len() {
        let id = &wav[pos..pos + 4];
        let size = u32::from_le_bytes(wav[pos + 4..pos + 8].try_into().ok()?) as usize;
        let body = pos + 8;
        if id == b"fmt " && body + 12 <= wav.len() {
            byte_rate = u32::from_le_bytes(wav[body + 8..body + 12].try_into().ok()?);
        }
        if id == b"data" {
            if byte_rate == 0 {
                return None;
            }
            let len = size.min(wav.len() - body);
            return Some(std::time::Duration::from_secs_f64(len as f64 / byte_rate as f64));
        }
        pos = body.checked_add(size)?.checked_add(size & 1)?;
    }
    None
}

/// 再生の状態: 再生中の WAV (SND_ASYNC で再生している間は、データを持ち続ける必要がある) と、停止の回数。
/// 「止めたか」の確認・再生の開始・停止は、すべてこの鍵の中で行う (確認と開始の間に停止が入って、止めたあとに鳴らないように)
struct WavPlayState {
    wav: Option<Vec<u8>>,
    stop_gen: u64,
}

static WAV_PLAY: std::sync::Mutex<WavPlayState> = std::sync::Mutex::new(WavPlayState { wav: None, stop_gen: 0 });

/// いまの停止の回数 (合成を始める前に覚えておき、play_wav_async_if に渡す)
pub fn wav_stop_gen() -> u64 {
    WAV_PLAY.lock().unwrap_or_else(|e| e.into_inner()).stop_gen
}

/// 止めていなければ (停止の回数が gen のままなら) WAV を止められる形で再生する。すぐ戻る (終わるまで待つのは呼ぶ側)。
/// 再生したら true、止めていたので再生しなかったら false
#[cfg(windows)]
pub fn play_wav_async_if(wav: Vec<u8>, gen: u64) -> Result<bool, TtsError> {
    use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_FLAGS, SND_MEMORY, SND_NODEFAULT};
    use windows::core::PCWSTR;
    let mut st = WAV_PLAY.lock().unwrap_or_else(|e| e.into_inner());
    if st.stop_gen != gen {
        return Ok(false);
    }
    // 前の音を止めてから、前のデータを手放す (再生中のデータを先に手放さない)
    unsafe {
        let _ = PlaySoundW(PCWSTR::null(), None, SND_FLAGS(0));
    }
    st.wav = Some(wav);
    if let Some(w) = st.wav.as_ref() {
        // データは WAV_PLAY に置いたまま、次の再生か stop_wav まで手放さない
        unsafe {
            let _ = PlaySoundW(PCWSTR(w.as_ptr() as *const u16), None, SND_ASYNC | SND_MEMORY | SND_NODEFAULT);
        }
    }
    Ok(true)
}

#[cfg(not(windows))]
pub fn play_wav_async_if(_wav: Vec<u8>, _gen: u64) -> Result<bool, TtsError> {
    Err(TtsError::NotSupported)
}

/// 再生中の音を止め、停止の回数を進める (合成中・再生待ちのものは、このあと再生しない)
pub fn stop_wav() {
    let mut st = WAV_PLAY.lock().unwrap_or_else(|e| e.into_inner());
    st.stop_gen = st.stop_gen.wrapping_add(1);
    #[cfg(windows)]
    {
        use windows::Win32::Media::Audio::{PlaySoundW, SND_FLAGS};
        use windows::core::PCWSTR;
        unsafe {
            let _ = PlaySoundW(PCWSTR::null(), None, SND_FLAGS(0));
        }
    }
    st.wav = None;
}

/// Simple URL encoding for VOICEVOX API
fn urlencoding(text: &str) -> String {
    let mut encoded = String::new();
    for byte in text.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(*byte as char);
            }
            _ => {
                encoded.push_str(&format!("%{:02X}", byte));
            }
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_text_unlimited() {
        assert_eq!(truncate_text("hello", 0), "hello");
    }

    #[test]
    fn truncate_text_within_limit() {
        assert_eq!(truncate_text("hello", 10), "hello");
    }

    #[test]
    fn truncate_text_exceeds_limit() {
        assert_eq!(truncate_text("こんにちは世界", 3), "こんに");
    }

    #[test]
    fn tts_queue_basic() {
        let mut q = TtsQueue::new();
        q.set_items(vec![
            TtsQueueItem { response_no: 1, text: "a".to_string() },
            TtsQueueItem { response_no: 2, text: "b".to_string() },
        ]);
        assert!(q.is_speaking());
        let item = q.next_item().unwrap();
        assert_eq!(item.response_no, 1);
        let item = q.next_item().unwrap();
        assert_eq!(item.response_no, 2);
        assert!(q.next_item().is_none());
        assert!(!q.is_speaking());
    }

    /// 記録用の代役の RemoteTalk.exe を作る (受け取った引数を、同じフォルダの calls.log に 1 行ずつ書く。
    /// /T のときは、棒読みちゃんへ渡すのに時間がかかる場面を作るため、少し待ってから書く)
    #[cfg(windows)]
    fn stub_remote_talk(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("livefake-bouyomi-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("stub.rs");
        std::fs::write(&src, r#"
use std::io::Write;
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(|a| a == "/T").unwrap_or(false) { std::thread::sleep(std::time::Duration::from_millis(300)); }
    let log = std::env::current_exe().unwrap().with_file_name("calls.log");
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(log).unwrap();
    // 1 行を 1 回の書き込みで書く。writeln! は本文と改行を別々に書くので、同時に動いた 2 つの代役の行が
    // 1 行に混ざり、試験がときどき失敗していた (2026-12-10、15 回中 3 回)
    f.write_all(format!("{}\n", args.join("\t")).as_bytes()).unwrap();
}
"#).unwrap();
        let exe = dir.join("RemoteTalk.exe");
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
        let out = std::process::Command::new(rustc).arg("--edition=2021").arg("-o").arg(&exe).arg(&src).output().expect("rustc を起動できない");
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        // できたての exe は最初の起動が遅いことがある (ウイルス対策の検査など)。時間を計る前に 1 回動かしておく
        let log = dir.join("calls.log");
        let _ = std::process::Command::new(&exe).arg("/warmup").status();
        let _ = std::fs::remove_file(&log);
        (exe, log)
    }

    // 止めるとき、棒読みちゃんへ渡した文章も止める: 渡している途中の分が届いてから、残りを取り消し、今の行を飛ばす。
    // 止めている途中に頼まれた分は、止め終わってから渡す
    #[cfg(windows)]
    #[test]
    fn bouyomi_stop_clears_then_skips() {
        let (exe, log) = stub_remote_talk("stop");
        let exe_s = exe.to_string_lossy().into_owned();
        let read = || std::fs::read_to_string(&log).unwrap_or_default();
        // 何も渡していなければ、何も送らない (ほかのソフトが頼んだ分を止めない)
        assert!(!bouyomi_stop().unwrap());
        assert_eq!(read(), "");

        bouyomi_speak(&exe_s, "ながいぶん", -1, -1, -1, 0).unwrap();
        bouyomi_speak(&exe_s, "つぎのぶん", -1, -1, -1, 0).unwrap();
        let exe2 = exe_s.clone();
        let late = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            bouyomi_speak(&exe2, "とめたあとのぶん", -1, -1, -1, 0).unwrap();
        });
        assert!(bouyomi_stop().unwrap(), "渡した文章があるので、止める指示を送る");
        late.join().unwrap();
        // 止めたあとに頼まれた分が届くまで待つ
        let mut lines: Vec<String> = Vec::new();
        for _ in 0..100 {
            lines = read().lines().map(|l| l.split('\t').take(2).collect::<Vec<_>>().join(" ")).collect();
            if lines.len() >= 5 { break; }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let pos = |what: &str| lines.iter().position(|l| l == what).unwrap_or_else(|| panic!("{what} が無い: {lines:?}"));
        let (clear, skip) = (pos("/Clear"), pos("/Skip"));
        assert!(pos("/T ながいぶん") < clear && pos("/T つぎのぶん") < clear, "渡している途中の分が届いてから取り消す: {lines:?}");
        assert!(clear < skip, "残りを取り消してから、今の行を飛ばす: {lines:?}");
        assert!(skip < pos("/T とめたあとのぶん"), "止めている途中に頼まれた分は、止め終わってから渡す: {lines:?}");
        // 止めたあと何も渡していない間は、もう送らない。そのあと渡したら、また止められる
        let n = read().lines().count();
        std::thread::sleep(std::time::Duration::from_millis(400));
        assert!(bouyomi_stop().unwrap(), "止めたあとに渡した分があるので、もう一度止められる");
        assert!(!bouyomi_stop().unwrap());
        assert_eq!(read().lines().count(), n + 2);
        let _ = std::fs::remove_dir_all(exe.parent().unwrap());
    }

    #[test]
    fn bouyomi_rejects_invalid_path() {
        let result = bouyomi_speak("C:\\malware.exe", "test", 0, 0, 0, 0);
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("RemoteTalk.exe"));
    }

    fn wav(byte_rate: u32, data_len: usize, extra_chunk: bool) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(b"RIFF");
        v.extend_from_slice(&0u32.to_le_bytes());
        v.extend_from_slice(b"WAVE");
        v.extend_from_slice(b"fmt ");
        v.extend_from_slice(&16u32.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes()); // PCM
        v.extend_from_slice(&1u16.to_le_bytes()); // mono
        v.extend_from_slice(&24000u32.to_le_bytes());
        v.extend_from_slice(&byte_rate.to_le_bytes());
        v.extend_from_slice(&2u16.to_le_bytes());
        v.extend_from_slice(&16u16.to_le_bytes());
        if extra_chunk {
            v.extend_from_slice(b"LIST");
            v.extend_from_slice(&3u32.to_le_bytes());
            v.extend_from_slice(&[0, 0, 0, 0]); // 奇数の大きさ + 詰め物
        }
        v.extend_from_slice(b"data");
        v.extend_from_slice(&(data_len as u32).to_le_bytes());
        v.resize(v.len() + data_len, 0);
        v
    }

    #[test]
    fn wav_duration_from_header() {
        let d = wav_duration(&wav(48000, 96000, false)).unwrap();
        assert_eq!(d.as_millis(), 2000);
        let d = wav_duration(&wav(48000, 24000, true)).unwrap();
        assert_eq!(d.as_millis(), 500);
        assert!(wav_duration(b"not a wav file").is_none());
        assert!(wav_duration(&wav(0, 100, false)).is_none());
    }

    /// 止めたあとは、止める前に覚えた回数では再生しない (確認と開始が同じ鍵の中なので、止めたあとに鳴らない)
    #[cfg(windows)]
    #[test]
    fn stale_gen_does_not_play() {
        let g = wav_stop_gen();
        stop_wav();
        assert_ne!(wav_stop_gen(), g);
        assert!(!play_wav_async_if(Vec::new(), g).unwrap());
    }
}
