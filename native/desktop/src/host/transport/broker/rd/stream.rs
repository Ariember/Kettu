//! One worker per viewer owns both streams and the latest pending JPEG.
//! Only the GPUI acknowledgement queue is shared with the broker.
use super::*;
use crate::host::services::{BinaryFrame, BinaryService};
use std::io::Cursor;

pub(super) struct Viewer {
    pub host: String,
    pub seq: u32,
    pub generation: u64,
    pub hub: Arc<SshHostHub>,
    pub view: Arc<Mutex<View>>,
    pub cancel: CancelToken,
    pub responses: Sender<Event>,
    pub viewer: String,
    pub offered_clipboard: bool,
    pub route: &'static str,
}

struct Lane(Arc<MuxStreamHandle>);

impl Drop for Lane {
    fn drop(&mut self) {
        self.0.cancel(None);
    }
}

struct Stream<'a> {
    viewer: &'a Viewer,
    control: Lane,
    video: Lane,
    start: Instant,
    last_emit: Option<Instant>,
    pending: Option<BinaryFrame>,
    invalid: u32,
    dropped: u64,
    bytes: u64,
    frames: u64,
    rtt: Option<u64>,
    stats: Value,
    clipboard: clipboard::Transfer,
}

fn jpeg(data: &[u8]) -> ResultOf<(u32, u32)> {
    if !data.starts_with(&[0xff, 0xd8]) {
        return Err("invalid_frame");
    }
    let (w, h) = image::ImageReader::with_format(Cursor::new(data), image::ImageFormat::Jpeg)
        .into_dimensions()
        .map_err(|_| "invalid_frame")?;
    if w == 0 || h == 0 || w > 8192 || h > 8192 || w * h > 16_777_216 {
        return Err("frame_too_large");
    }
    Ok((w, h))
}

impl Viewer {
    fn event(&self, mut data: Value) -> ResultOf<()> {
        data["sessionSeq"] = json!(self.seq);
        data["hostId"] = json!(self.host);
        services::notify(&self.responses, "rd", vec![data])
    }

    fn open(&self, target: LaneTarget, meta: Value, window: usize) -> ResultOf<Lane> {
        self.hub
            .open_data_stream_for_generation(
                &self.host,
                self.generation,
                target,
                meta.as_object().cloned(),
                OpenStreamOptions {
                    init_window: Some(window),
                    timeout: Some(Duration::from_secs(15)),
                    cancel: Some(self.cancel.clone()),
                },
            )
            .map(Lane)
            .map_err(|e| match e.code.as_str() {
                "restricted" => "restricted",
                "forbidden" | "permission_denied" => "permission_denied",
                "not_found" => "not_found",
                "timeout" => "timeout",
                "busy" => "busy",
                "unavailable" => "unavailable",
                _ => "connection_failed",
            })
    }

    pub(super) fn run(self, meta: Value, rx: mpsc::Receiver<Value>) {
        let result = self.connect(meta, rx);
        if !self.cancel.is_cancelled() {
            let event = match result {
                Ok(()) => json!({"event":"closed","reason":"host_disconnected"}),
                Err(
                    code @ ("transport_dropped" | "idle_timeout" | "host_disconnected"
                    | "viewer_closed"),
                ) => json!({"event":"closed","reason":code}),
                Err(code) => json!({"event":"error","error":{"code":match code {
                    "restricted"|"permission_denied"|"not_found"|"timeout"|"busy"|"unavailable"|
                    "invalid_frame"|"frame_too_large"|"unsupported_codec"=>code,
                    _=>"connection_failed"
                }}}),
            };
            self.cancel.cancel("viewer_finished");
            let _ = self.event(event);
        }
    }

    fn connect(&self, meta: Value, rx: mpsc::Receiver<Value>) -> ResultOf<()> {
        let control = self.open(LaneTarget::DesktopControl, meta, 262_144)?;
        let video = self.open(
            LaneTarget::DesktopVideo,
            json!({"viewerId":self.viewer}),
            1_048_576,
        )?;
        if self.hub.online_generation() != Some(self.generation) || self.cancel.is_cancelled() {
            return Err("transport_dropped");
        }
        {
            let mut v = self.view.lock().map_err(|_| "connection_failed")?;
            v.summary["phase"] = json!("live");
            v.summary["routeKind"] = json!(self.route);
        }
        self.event(json!({"event":"phase","phase":"live","routeKind":self.route}))?;
        Stream {
            viewer: self,
            control,
            video,
            start: Instant::now(),
            last_emit: None,
            pending: None,
            clipboard: clipboard::Transfer::default(),
            invalid: 0,
            dropped: 0,
            frames: 0,
            bytes: 0,
            rtt: None,
            stats: Value::Null,
        }
        .pump(rx)
    }
}

fn next(lane: &Lane, cancel: &CancelToken, wait: Duration) -> ResultOf<Option<Vec<u8>>> {
    match lane.0.recv_next(Some(wait), Some(cancel)) {
        Ok(StreamEvent::Data(bytes)) => {
            lane.0.consume(bytes.len());
            Ok(Some(bytes))
        }
        Err(e) if e.code == "timeout" => Ok(None),
        _ => Err("transport_dropped"),
    }
}

impl Stream<'_> {
    fn clipboard_epoch(&self) -> Option<u64> {
        if self.viewer.cancel.is_cancelled()
            || self.viewer.hub.online_generation() != Some(self.viewer.generation)
        {
            return None;
        }
        let v = self.viewer.view.lock().ok()?;
        (v.focused && v.allows_clipboard()).then_some(v.clipboard_epoch)
    }

    fn clipboard_notice(&self, epoch: u64, code: Option<&str>) -> ResultOf<()> {
        if self.clipboard_epoch() == Some(epoch) {
            self.viewer
                .event(json!({"event":"clipboardNotice","code":code}))?;
        }
        Ok(())
    }

    fn offer_clipboard(&mut self, request: &Value) -> ResultOf<()> {
        let epoch = request["epoch"].as_u64().ok_or("invalid_request")?;
        if self.clipboard_epoch() != Some(epoch) {
            return Ok(());
        }
        let paste = request["paste"] == true;
        let text = match clipboard::read(|| self.clipboard_epoch() == Some(epoch)) {
            Ok(Some(text)) => text,
            Ok(None) => return Ok(()),
            Err(code) => return self.clipboard_notice(epoch, Some(code)),
        };
        let id = self.clipboard.next_id;
        self.clipboard.next_id = id.wrapping_add(1);
        let parts = clipboard::split(&text);
        for (index, part) in parts.iter().enumerate() {
            if self.clipboard_epoch() != Some(epoch) {
                return Ok(());
            }
            self.send(&json!({"type":"clipboard","id":id,"part":index,"parts":parts.len(),"text":part,"paste":paste}))?;
        }
        self.clipboard_notice(epoch, None)
    }

    fn receive_clipboard(&mut self, msg: &Value) -> ResultOf<()> {
        let Some(epoch) = self.clipboard_epoch() else {
            return Ok(());
        };
        if msg["type"] == "clipboard.long" {
            return self.clipboard_notice(epoch, Some("long"));
        }
        if let Some(text) = self.clipboard.receive(epoch, msg) {
            let code = clipboard::write(&text, || self.clipboard_epoch() == Some(epoch)).err();
            self.clipboard_notice(epoch, code)?;
        }
        Ok(())
    }

    fn send(&self, msg: &Value) -> ResultOf<()> {
        self.control
            .0
            .write(&wire::encode(msg)?, Some(&self.viewer.cancel))
            .map_err(|_| "transport_dropped")
    }

    fn pump(&mut self, rx: mpsc::Receiver<Value>) -> ResultOf<()> {
        let mut controls = wire::Decoder::default();
        let mut frames = wire::Decoder::default();
        let mut last_stats = Instant::now();
        let mut last_ping = Instant::now();
        let mut ping = 0u64;
        while !self.viewer.cancel.is_cancelled() {
            if self.viewer.hub.online_generation() != Some(self.viewer.generation) {
                return Err("transport_dropped");
            }
            for _ in 0..16 {
                let Some(chunk) = next(&self.control, &self.viewer.cancel, Duration::ZERO)? else {
                    break;
                };
                controls.read(&chunk, false, |p| {
                    let msg: Value =
                        serde_json::from_slice(&p[4..]).map_err(|_| "invalid_frame")?;
                    self.receive(&msg)
                })?;
            }
            for message in rx.try_iter().take(64) {
                if message["type"] == "local.clipboard" {
                    self.offer_clipboard(&message)?;
                    continue;
                }
                if message["type"] == "input"
                    && !self
                        .viewer
                        .view
                        .lock()
                        .map_err(|_| "connection_failed")?
                        .controlling()
                {
                    continue;
                }
                self.send(&message)?;
            }
            let paused = self
                .viewer
                .view
                .lock()
                .map_err(|_| "connection_failed")?
                .paused;
            if paused.is_some_and(|at| at.elapsed() >= Duration::from_secs(300)) {
                return Err("idle_timeout");
            }
            let delay = if paused.is_some() {
                Duration::from_millis(100)
            } else {
                Duration::from_millis(10)
            };
            if let Some(chunk) = next(&self.video, &self.viewer.cancel, delay)? {
                frames.read(&chunk, true, |packet| self.packet(packet))?;
            }
            self.flush()?;
            if paused.is_some() {
                continue;
            }
            if last_ping.elapsed() >= Duration::from_secs(2) {
                last_ping = Instant::now();
                ping += 1;
                self.send(&json!({"type":"session.ping","id":ping,"sentAtMs":self.start.elapsed().as_millis() as u64}))?;
            }
            if last_stats.elapsed() >= Duration::from_secs(1) {
                let seconds = last_stats.elapsed().as_secs_f64();
                last_stats = Instant::now();
                let (decode, width, height) = {
                    let v = self.viewer.view.lock().map_err(|_| "connection_failed")?;
                    (
                        v.decode_ms,
                        v.summary["width"].as_u64(),
                        v.summary["height"].as_u64(),
                    )
                };
                self.viewer.event(json!({"event":"stats","fps":(self.frames as f64/seconds).round() as u32,
                    "rttMs":self.rtt,"decodeMs":decode,"bitrateKbps":(self.bytes as f64*0.008/seconds).round() as u64,
                    "width":width.unwrap_or(0),"height":height.unwrap_or(0),
                    "droppedFrames":self.dropped.saturating_add(self.stats["droppedFrames"].as_u64().unwrap_or(0)),
                    "hardware":self.stats["hardware"]==true,"encodeMs":self.stats["timing"]["encodeMs"].as_f64(),
                    "estimatedBandwidthKbps":self.stats["estimatedBandwidthBps"].as_u64().map(|v|v/1000),
                    "keyframesLastMinute":self.stats["keyframesLastMinute"].as_u64()}))?;
                self.frames = 0;
                self.bytes = 0;
            }
        }
        Ok(())
    }

    fn receive(&mut self, msg: &Value) -> ResultOf<()> {
        match msg["type"].as_str() {
            Some("session.ready" | "mode.changed" | "displays.changed") => {
                let ready = msg["type"] == "session.ready";
                let displays = msg["type"] == "displays.changed";
                if !displays && msg["viewerId"] != self.viewer.viewer {
                    return Err("invalid_frame");
                }
                if ready && msg["codec"] != "jpeg" {
                    return Err("unsupported_codec");
                }
                let mut deny = false;
                let mut release = false;
                let mut v = self.viewer.view.lock().map_err(|_| "connection_failed")?;
                if ready || displays {
                    v.summary["displays"] = wire::displays(&msg["displays"]);
                    v.summary["activeDisplayIndex"] = json!(
                        msg["activeDisplayIndex"]
                            .as_u64()
                            .filter(|n| *n <= 15)
                            .unwrap_or(0)
                    );
                }
                if ready {
                    v.blur();
                    v.summary["clipboard"] =
                        json!(self.viewer.offered_clipboard && msg["clipboard"] == true);
                    v.summary["viewerId"] = json!(self.viewer.viewer);
                    v.summary["codec"] = json!("jpeg");
                    v.summary["hardware"] = json!(msg["hardware"] == true);
                    for key in ["width", "height"] {
                        v.summary[key] =
                            json!(msg[key].as_u64().filter(|n| (1..=8192).contains(n)));
                    }
                    let operator = &msg["agentOperator"];
                    let name = wire::clean(&operator["agentName"], 80);
                    v.summary["agentOperator"] = if name.is_empty() {
                        Value::Null
                    } else {
                        json!({"agentName":name,"sourceHostName":wire::clean(&operator["sourceHostName"],80)})
                    };
                }
                if !displays {
                    v.summary["activeController"] = wire::controller(&msg["activeController"]);
                    if msg["mode"] == "control" && v.wants_control && v.paused.is_none() {
                        v.confirmed = true;
                        v.summary["mode"] = json!("control");
                    } else {
                        release = v.confirmed;
                        deny = msg["mode"] == "control";
                        v.revoke();
                    }
                }
                if v.focused && !v.allows_clipboard() {
                    v.blur();
                }
                let mut event = v.summary.clone();
                drop(v);
                if release {
                    self.send(&json!({"type":"input.releaseAll"}))?;
                }
                if deny {
                    self.send(&json!({"type":"session.setMode","mode":"view"}))?;
                }
                event["event"] = json!(if ready {
                    "ready"
                } else if displays {
                    "displays"
                } else {
                    "mode"
                });
                self.viewer.event(event)?;
            }
            Some("session.closed") => return Err("host_disconnected"),
            Some("session.pong") => {
                let now = self.start.elapsed().as_millis() as u64;
                self.rtt = msg["sentAtMs"]
                    .as_u64()
                    .and_then(|t| now.checked_sub(t))
                    .filter(|n| *n < 60_000)
                    .map(|n| n.max(1));
            }
            Some("session.stats") => self.stats = msg.clone(),
            Some("clipboard" | "clipboard.long") => self.receive_clipboard(msg)?,
            Some("cursor.state") => {
                let coord = |k: &str| msg[k].as_f64().unwrap_or(0.5).clamp(0.0, 1.0);
                let shape = match msg["shape"].as_str() {
                    Some(
                        s @ ("ibeam" | "pointingHand" | "crosshair" | "resizeHorizontal"
                        | "resizeVertical"),
                    ) => s,
                    _ => "arrow",
                };
                self.viewer
                    .event(json!({"event":"cursor","x":coord("x"),"y":coord("y"),
                    "visible":msg["visible"]==true,"shape":shape}))?;
            }
            Some("notice") => {
                if let Some(code) = wire::notice(&msg["code"]) {
                    if code == "permission_lost" {
                        self.viewer
                            .view
                            .lock()
                            .map_err(|_| "connection_failed")?
                            .revoke();
                        self.send(&json!({"type":"input.releaseAll"}))?;
                        self.viewer
                            .event(json!({"event":"mode","mode":"view","activeController":null}))?;
                    }
                    self.viewer.event(json!({"event":"notice","code":code}))?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn packet(&mut self, p: &[u8]) -> ResultOf<()> {
        let seq = u32::from_be_bytes(p[4..8].try_into().map_err(|_| "invalid_frame")?);
        let (paused, decode) = {
            let v = self.viewer.view.lock().map_err(|_| "connection_failed")?;
            (v.paused.is_some(), v.decode_ms)
        };
        let mut ack = json!({"type":"video.ack","seq":seq,"recvAtUs":self.start.elapsed().as_micros() as u64,"bytes":p.len()});
        if let Some(ms) = decode {
            ack["decodeMs"] = json!(ms);
        }
        self.send(&ack)?;
        if paused {
            return Ok(());
        }
        let dimensions = if p[1] == 0x10 {
            jpeg(&p[24..])
        } else {
            Err("unsupported_codec")
        };
        let (width, height) = match dimensions {
            Ok(size) => size,
            Err(code) => {
                self.dropped += 1;
                self.invalid += 1;
                if self.invalid >= if self.last_emit.is_some() { 15 } else { 5 } {
                    return Err(code);
                }
                return Ok(());
            }
        };
        self.invalid = 0;
        self.bytes += p.len() as u64;
        let frame = BinaryFrame {
            id: 0,
            service: BinaryService::Rd,
            data: json!({"event":"frame","sessionSeq":self.viewer.seq,"hostId":self.viewer.host,
                "seq":seq,"displayIndex":p[2],"width":width,"height":height,"cursorIncluded":p[3]&1!=0}),
            payload: p[24..].to_vec(),
        };
        if self.pending.replace(frame).is_some() {
            self.dropped += 1;
        }
        Ok(())
    }

    fn flush(&mut self) -> ResultOf<()> {
        if self.pending.is_none() {
            return Ok(());
        }
        let mut v = self.viewer.view.lock().map_err(|_| "connection_failed")?;
        if v.paused.is_some() {
            self.pending = None;
            return Ok(());
        }
        if let Some(at) = self.last_emit {
            if at.elapsed() < Duration::from_millis(50) {
                return Ok(());
            }
            if v.sent.len() >= 2 {
                if at.elapsed() < Duration::from_millis(1500) {
                    return Ok(());
                }
                v.sent.clear();
            }
        }
        let frame = self.pending.take().ok_or("invalid_frame")?;
        v.sent
            .push_back(frame.data["seq"].as_u64().ok_or("invalid_frame")? as u32);
        v.summary["width"] = frame.data["width"].clone();
        v.summary["height"] = frame.data["height"].clone();
        drop(v);
        self.last_emit = Some(Instant::now());
        self.frames += 1;
        emit(
            &self.viewer.responses,
            Response {
                v: VERSION,
                update: Update::ServiceBinary(frame),
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn desktop_lanes_are_only_the_two_fixed_plugin_channels() {
        assert_eq!(
            LaneTarget::DesktopControl.to_json(),
            json!({"kind":"plugin","pluginId":"sh.kettu.remote-desktop","channel":"rd/control"})
        );
        assert_eq!(LaneTarget::DesktopVideo.to_json()["channel"], "rd/video");
    }
    #[test]
    fn view_control_is_not_granted_by_either_party_alone() {
        let mut view = View::new(
            1,
            &json!({"id":"h","name":"host"}),
            &json!("auto"),
            &Value::Null,
        );
        view.summary["phase"] = json!("live");
        view.confirmed = true;
        assert!(!view.controlling());
        view.confirmed = false;
        view.wants_control = true;
        assert!(!view.controlling());
        view.confirmed = true;
        assert!(view.controlling());
        view.clipboard_enabled = true;
        assert!(!view.allows_clipboard());
        view.summary["viewerId"] = json!("a");
        view.summary["clipboard"] = json!(true);
        assert!(view.allows_clipboard());
        view.summary["activeController"] = json!({"viewerId":"b"});
        assert!(!view.allows_clipboard());
        view.focused = true;
        view.revoke();
        assert!(!view.controlling());
        assert!(!view.focused);
    }
    #[test]
    fn packet_dimensions_are_never_trusted_over_the_jpeg() {
        assert_eq!(jpeg(&[0xff, 0xd8, 0, 1, 2]), Err("invalid_frame"));
        let mut encoded = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut encoded)
            .encode(&[0; 18], 2, 3, image::ExtendedColorType::Rgb8)
            .unwrap();
        assert_eq!(jpeg(&encoded), Ok((2, 3)));
    }
}
