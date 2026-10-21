//! Only bounded failure categories are shown; never echo remote payloads.
use std::error::Error;
use std::sync::{mpsc, OnceLock};

struct TraceEvent {
    at: std::time::Instant,
    stage: &'static str,
    values: [u64; 3],
}
static TRACE: OnceLock<mpsc::SyncSender<TraceEvent>> = OnceLock::new();

/// Opt-in troubleshooting only. Producers never wait for disk I/O. Callers
/// must use fixed stage labels and numeric state, never user content.
pub fn trace(stage: &'static str, values: [u64; 3]) {
    if let Some(tx) = TRACE.get() {
        let _ = tx.try_send(TraceEvent {
            at: std::time::Instant::now(),
            stage,
            values,
        });
    }
}

pub fn start_trace(path: &std::path::Path) -> std::io::Result<()> {
    if TRACE.get().is_some() {
        return Ok(());
    }
    // Never overwrite a previous reproduction: the caller chooses a new path.
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    let start = std::time::Instant::now();
    let (tx, rx) = mpsc::sync_channel::<TraceEvent>(256);
    std::thread::Builder::new()
        .name("livedrop-drag-trace".into())
        .spawn(move || write_trace(file, rx, start, 2 * 1024 * 1024))?;
    let _ = TRACE.set(tx);
    trace("trace-start", [crate::protocol::VERSION as u64, 0, 0]);
    Ok(())
}
fn write_trace(
    mut file: impl std::io::Write,
    rx: mpsc::Receiver<TraceEvent>,
    start: std::time::Instant,
    limit: usize,
) {
    let mut bytes = 0;
    while let Ok(event) = rx.recv() {
        let line = format!(
            "{} {} {} {} {}\n",
            event.at.saturating_duration_since(start).as_micros(),
            event.stage,
            event.values[0],
            event.values[1],
            event.values[2]
        );
        if bytes + line.len() > limit {
            break;
        }
        if file
            .write_all(line.as_bytes())
            .and_then(|_| file.flush())
            .is_err()
        {
            break;
        }
        bytes += line.len();
    }
}
pub fn failure(error: &(dyn Error + Send + Sync + 'static)) -> String {
    if let Some(io) = error.downcast_ref::<std::io::Error>() {
        return format!(
            "系统/网络 I/O {:?}（代码 {}）",
            io.kind(),
            io.raw_os_error().unwrap_or(0)
        );
    }
    if let Some(json) = error.downcast_ref::<serde_json::Error>() {
        return format!(
            "协议解析 {:?}，行{}列{}",
            json.classify(),
            json.line(),
            json.column()
        );
    }
    if error.downcast_ref::<rustls::Error>().is_some() {
        return "TLS 协议或证书验证失败".into();
    }
    let text = error.to_string();
    match text.as_str() {
        "peer disconnected" | "socket write closed" | "TLS stream closed" => {
            "对端关闭了连接".into()
        }
        "heartbeat timeout" => "未收到对端心跳（超时）".into(),
        "TLS handshake timeout" | "Hello timeout" => "安全握手超时".into(),
        "invalid Hello" | "TLS peer identity/protocol mismatch" => {
            "设备身份或协议版本不匹配".into()
        }
        "display configuration changed; reconnect" => "屏幕布局发生变化，需要重连".into(),
        "message rate limit" | "message rate exceeded" => "消息频率超过限制".into(),
        "outgoing queue overloaded" | "incoming buffer overflow" => "网络消息队列拥塞".into(),
        "invalid input fields" | "invalid input event" | "local input invalid" => {
            "鼠标键盘事件字段或坐标不合法".into()
        }
        "invalid control lease"
        | "invalid drag lease"
        | "invalid drag id"
        | "invalid drag manifest id" => "控制或拖放会话标识不合法".into(),
        "message before Hello" | "application message before authentication" => {
            "握手完成前收到业务消息".into()
        }
        "invalid message length" | "frame too large" => "协议消息长度超限".into(),
        "unexpected file acknowledgement" | "premature file completion" => {
            "文件确认顺序不匹配".into()
        }
        "file transfer timed out" => "文件传输无进展超时".into(),
        "unsafe or unsupported Windows filename" => "文件名不符合 Windows 安全规则".into(),
        "invalid transfer metadata" | "invalid chunk fields" | "oversize file chunk" => {
            "文件元数据或数据块不合法".into()
        }
        _ => "内部状态校验失败（未回显原始数据）".into(),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trace_writer_is_bounded_and_preserves_stage_order() {
        let start = std::time::Instant::now();
        let (tx, rx) = mpsc::sync_channel(3);
        for stage in ["ole-enter", "ole-release-seen", "ole-exit"] {
            tx.send(TraceEvent {
                at: start,
                stage,
                values: [1, 2, 3],
            })
            .unwrap();
        }
        drop(tx);
        let mut output = Vec::new();
        write_trace(&mut output, rx, start, 48);
        let text = String::from_utf8(output).unwrap();
        assert_eq!(text, "0 ole-enter 1 2 3\n0 ole-release-seen 1 2 3\n");
        assert!(text.len() <= 48);
    }
    #[test]
    fn errors_do_not_echo_payload_or_path() {
        let unknown: Box<dyn Error + Send + Sync> = "secret clipboard /private/path".into();
        assert!(!failure(unknown.as_ref()).contains("secret"));
        let json = serde_json::from_str::<u32>("\"sensitive text\"").unwrap_err();
        assert!(!failure(&json).contains("sensitive"));
        assert!(failure(&std::io::Error::from_raw_os_error(10013)).contains("10013"));
    }
}
