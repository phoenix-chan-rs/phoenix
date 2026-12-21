//! The floating Quick Reply window (Step 5.4, `QuickReplyDialog` in `src/qr.ts`).
//!
//! * XT layout: header (board / reply target, custom-cooldown clock, auto-hide, close) that
//!   drags the window; name + options (sage) + subject with persona suggestions; board flag;
//!   the multi-line comment ([`TextArea`]) with its character counter and a resize grip;
//!   file attach (native picker, drag-and-drop onto the window, `Ctrl+V` image paste via
//!   `arboard`, Oekaki drawing), editable / random file name, spoiler; captcha; Post.
//! * Captcha ([`crate::captcha`]): "Get Captcha" fetches one challenge; the person slides
//!   the layers (mouse or arrow keys) and types the characters, or picks each task image.
//!   A 4chan Pass skips it; Cloudflare-gated challenges and unsupported kinds offer the
//!   thread in the external browser.
//! * Posting goes through [`crate::qr_model::PostTarget`]: 4chan while the "Enable posting
//!   to 4chan" setting is on (the default), or a loopback mock from `PHOENIX_POST_ENDPOINT`.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use chan_api::{BoardInfo, PostSuccess};
use gpui::{
    AnyElement, App, AppContext, Bounds, Context, DragMoveEvent, Entity, EventEmitter,
    ExternalPaths, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, ParentElement, Pixels, Point, Render, RenderImage, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Task, Window, canvas, div, img, point, px,
};
use storage::AppSettings;

use crate::captcha::{
    CaptchaInput, CaptchaPhase, CaptchaSession, decode_image_payload, is_same_origin,
    parse_html_notice, parse_task_prompt, slider_key_step, slider_value_at, thumb_left,
};
use crate::captcha_web::{CaptchaWeb, WebMsg};
use crate::oekaki::{OekakiEvent, OekakiView};
use crate::qr_model::{
    Attachment, CooldownRecord, PostFailure, PostTarget, QrDraft, build_request, char_count,
    classify_post_error, format_size, insert_quote, is_sage, random_filename,
    remaining_cooldown_secs, submit_and_record, toggle_sage, validate, wrap_selection,
};
use crate::textarea::{TextArea, TextAreaEvent};
use crate::theme::ThemePalette;
use crate::widgets::{TextInput, TextInputEvent, tooltip};

const DEFAULT_COMMENT_W: f32 = 320.0;
const DEFAULT_COMMENT_H: f32 = 110.0;
const MIN_COMMENT_W: f32 = 240.0;
const MIN_COMMENT_H: f32 = 50.0;
const MAX_UPLOAD_BYTES: u64 = 32 * 1024 * 1024;
const TASK_SLIDER_W: f32 = 260.0;
const THUMB_W: f32 = 14.0;

/// Settings the QR asks the shell to write (through `PhoenixShell::persist`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QrSetting {
    Name(String),
    CaptchaTicket(String),
    Size(String),
    CustomCooldownEnabled(bool),
}

/// What the Quick Reply asks the shell to do.
#[derive(Debug, Clone)]
pub enum QrEvent {
    Close,
    Toast(String, bool),
    OpenUrl(String),
    Persist(QrSetting),
    Posted {
        result: PostSuccess,
        subject: String,
        comment: String,
    },
}

/// Drag payloads (header move, comment resize, captcha slider).
#[derive(Clone, Copy)]
struct MoveDrag;
#[derive(Clone, Copy)]
struct ResizeDrag;
#[derive(Clone, Copy)]
struct SliderDrag;

/// Invisible drag preview.
struct NoPreview;
impl Render for NoPreview {
    fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// A decoded image ready for GPUI plus its pixel size.
#[derive(Clone)]
struct Pic {
    image: Arc<RenderImage>,
    w: u32,
    h: u32,
}

#[derive(Default, Clone)]
struct CaptchaPics {
    fg: Option<Pic>,
    bg: Option<Pic>,
    prompts: Vec<Vec<Option<Pic>>>,
    items: Vec<Vec<Option<Pic>>>,
}

fn decode_pic(bytes: &[u8], max: Option<(u32, u32)>) -> Option<Pic> {
    let media = media_engine::decode_image_bytes(bytes, max).ok()?;
    let mut rgba = crate::thumbs::first_frame(&media)?;
    let (w, h) = rgba.dimensions();
    crate::thumbs::rgba_to_bgra(&mut rgba);
    Some(Pic {
        image: Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])),
        w,
        h,
    })
}

fn decode_payload(raw: &str) -> Option<Pic> {
    decode_pic(&decode_image_payload(raw)?, None)
}

/// 4chan's posting host and the page origin its captcha and posts are sent from.
const SYS_ORIGIN: &str = "https://sys.4chan.org";
const BOARDS_ORIGIN: &str = "https://boards.4chan.org";

/// Work for the captcha webview (`crate::captcha_web`), queued until it has started.
enum WebAction {
    Captcha {
        page: String,
        url: String,
    },
    /// Open an interactive `sys.4chan.org` page (e.g. email verification at `/signin`) inside
    /// Phoenix's WebView2 so its session cookies persist in `<data dir>/webview`.
    OpenUrl {
        url: String,
    },
    Post {
        /// `None`: any page of the site will do (keep the current one).
        page: Option<String>,
        url: String,
        content_type: String,
        body: Vec<u8>,
        tag: String,
    },
}

/// Answer to a deletion sent through the webview.
pub type DeleteReply =
    tokio::sync::oneshot::Receiver<Result<chan_api::DeleteOutcome, chan_api::PostError>>;
type DeleteSender =
    tokio::sync::oneshot::Sender<Result<chan_api::DeleteOutcome, chan_api::PostError>>;

fn apply_web(web: &mut CaptchaWeb, action: WebAction) {
    match action {
        WebAction::Captcha { page, url } => {
            web.set_page(&page);
            web.request_captcha(&url);
        }
        WebAction::OpenUrl { url } => {
            web.open_url(&url);
        }
        WebAction::Post {
            page,
            url,
            content_type,
            body,
            tag,
        } => {
            if let Some(page) = page {
                web.set_page(&page);
            }
            web.post(&url, &content_type, &body, &tag);
        }
    }
}

fn captcha_pics(ch: &chan_api::CaptchaChallenge) -> CaptchaPics {
    CaptchaPics {
        fg: ch.img.as_deref().and_then(decode_payload),
        bg: ch.bg.as_deref().and_then(decode_payload),
        prompts: ch
            .tasks
            .iter()
            .map(|t| {
                parse_task_prompt(t.str.as_deref(), t.img.as_deref())
                    .images
                    .iter()
                    .map(|raw| decode_payload(raw))
                    .collect()
            })
            .collect(),
        items: ch
            .tasks
            .iter()
            .map(|t| t.items.iter().map(|i| decode_payload(i)).collect())
            .collect(),
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub struct QuickReply {
    palette: &'static ThemePalette,
    settings: AppSettings,
    boards: Arc<Vec<BoardInfo>>,
    core: Option<app_core::AppCore>,
    target: PostTarget,
    pub open: bool,
    board: String,
    context_thread: Option<u64>,
    target_thread: Option<u64>,
    name: Entity<TextInput>,
    email: Entity<TextInput>,
    subject: Entity<TextInput>,
    file_name: Entity<TextInput>,
    captcha_text: Entity<TextInput>,
    signin_url: Entity<TextInput>,
    pub comment: Entity<TextArea>,
    spoiler: bool,
    flag: Option<String>,
    attachment: Option<Attachment>,
    attachment_thumb: Option<Pic>,
    captcha: CaptchaSession,
    captcha_pics: CaptchaPics,
    captcha_loading: bool,
    /// The hidden browser engine 4chan's captcha and posts go through (`crate::captcha_web`).
    web: Option<CaptchaWeb>,
    web_starting: bool,
    web_queue: Vec<WebAction>,
    web_rx: Option<Task<()>>,
    /// Where the Cloudflare check is shown (the captcha area, window coordinates).
    web_area: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The draft of a post the webview is sending.
    web_post: Option<QrDraft>,
    /// Deletions sent through the webview, by tag.
    web_deletes: HashMap<String, DeleteSender>,
    web_delete_seq: u64,
    hwnd: Option<isize>,
    cooldowns: HashMap<String, CooldownRecord>,
    last_post_ms: u64,
    submitting: bool,
    error: Option<PostFailure>,
    notice: Option<String>,
    /// Top-left in window coordinates once moved (`None` = bottom-right corner).
    pos: Option<Point<Pixels>>,
    press: Option<Point<Pixels>>,
    grab: Option<Point<Pixels>>,
    comment_size: (f32, f32),
    resize_start: Option<(Point<Pixels>, (f32, f32))>,
    resized: bool,
    autohide: bool,
    hovered: bool,
    drop_hover: bool,
    oekaki: Option<(Entity<OekakiView>, Subscription)>,
    slider_focus: FocusHandle,
    slider_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    ticker: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<QrEvent> for QuickReply {}

impl QuickReply {
    pub fn new(
        palette: &'static ThemePalette,
        settings: AppSettings,
        boards: Arc<Vec<BoardInfo>>,
        core: Option<app_core::AppCore>,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cx.new(|cx| TextInput::new("Name (Anonymous)", palette, cx));
        let email = cx.new(|cx| TextInput::new("Options (sage)", palette, cx));
        let subject = cx.new(|cx| TextInput::new("Subject", palette, cx));
        let file_name = cx.new(|cx| TextInput::new("Filename", palette, cx));
        let captcha_text = cx.new(|cx| TextInput::new("Type the aligned characters…", palette, cx));
        let signin_url = cx.new(|cx| {
            TextInput::new(
                "Paste email verification link (https://sys.4chan.org/…) + Enter",
                palette,
                cx,
            )
        });
        let comment = cx.new(|cx| {
            TextArea::new(
                "Comment… (Ctrl+S spoiler · Alt+C code · Alt+S sage · Ctrl+Enter post)",
                palette,
                cx,
            )
        });
        let subs = vec![
            cx.subscribe(&comment, |_, _, _: &TextAreaEvent, cx| cx.notify()),
            cx.subscribe(&email, |this, _, e: &TextInputEvent, cx| {
                if *e == TextInputEvent::Escape {
                    this.close(cx);
                }
                cx.notify();
            }),
            cx.subscribe(&name, |this, _, e: &TextInputEvent, cx| {
                if *e == TextInputEvent::Escape {
                    this.close(cx);
                }
            }),
            cx.subscribe(&subject, |this, _, e: &TextInputEvent, cx| {
                if *e == TextInputEvent::Escape {
                    this.close(cx);
                }
            }),
            cx.subscribe(&file_name, |this, _, e: &TextInputEvent, cx| match e {
                TextInputEvent::Changed(t) => {
                    if let Some(a) = this.attachment.as_mut() {
                        a.name = t.clone();
                        cx.notify();
                    }
                }
                TextInputEvent::Escape => this.close(cx),
                TextInputEvent::Submit(_) => {}
            }),
            cx.subscribe(&captcha_text, |this, _, e: &TextInputEvent, cx| match e {
                TextInputEvent::Changed(t) => {
                    this.captcha.set_typed_answer(t);
                    cx.notify();
                }
                TextInputEvent::Submit(_) => this.submit(false, cx),
                TextInputEvent::Escape => this.close(cx),
            }),
            cx.subscribe(&signin_url, |this, _, e: &TextInputEvent, cx| match e {
                TextInputEvent::Changed(_) => {}
                TextInputEvent::Submit(u) => this.navigate_signin(u, cx),
                TextInputEvent::Escape => this.close(cx),
            }),
        ];
        let comment_size = parse_size(&settings.qr_size)
            .filter(|_| settings.qr_remember_size)
            .unwrap_or((DEFAULT_COMMENT_W, DEFAULT_COMMENT_H));
        let target = PostTarget::from_settings(&settings);
        Self {
            palette,
            settings,
            boards,
            core,
            target,
            open: false,
            board: "g".into(),
            context_thread: None,
            target_thread: None,
            name,
            email,
            subject,
            file_name,
            captcha_text,
            signin_url,
            comment,
            spoiler: false,
            flag: None,
            attachment: None,
            attachment_thumb: None,
            captcha: CaptchaSession::default(),
            captcha_pics: CaptchaPics::default(),
            captcha_loading: false,
            web: None,
            web_starting: false,
            web_queue: Vec::new(),
            web_rx: None,
            web_area: Rc::new(Cell::new(None)),
            web_post: None,
            web_deletes: HashMap::new(),
            web_delete_seq: 0,
            hwnd: None,
            cooldowns: HashMap::new(),
            last_post_ms: 0,
            submitting: false,
            error: None,
            notice: None,
            pos: None,
            press: None,
            grab: None,
            comment_size,
            resize_start: None,
            resized: false,
            autohide: false,
            hovered: false,
            drop_hover: false,
            oekaki: None,
            slider_focus: cx.focus_handle(),
            slider_bounds: Rc::new(Cell::new(None)),
            ticker: None,
            _subs: subs,
        }
    }

    /// Overrides where posts go (tests / shell); the default comes from the environment.
    pub fn set_target(&mut self, target: PostTarget) {
        self.target = target;
    }

    pub fn target(&self) -> &PostTarget {
        &self.target
    }

    /// Settings, boards, theme and engine from the shell.
    pub fn set_env(
        &mut self,
        palette: &'static ThemePalette,
        settings: &AppSettings,
        boards: &Arc<Vec<BoardInfo>>,
        core: Option<&app_core::AppCore>,
        cx: &mut Context<Self>,
    ) {
        if !std::ptr::eq(self.palette, palette) {
            self.palette = palette;
            for i in [
                &self.name,
                &self.email,
                &self.subject,
                &self.file_name,
                &self.captcha_text,
                &self.signin_url,
            ] {
                i.update(cx, |i, _| i.set_palette(palette));
            }
            self.comment.update(cx, |c, _| c.set_palette(palette));
        }
        if self.settings != *settings {
            self.settings = settings.clone();
            self.target = PostTarget::from_settings(settings);
        }
        if !Arc::ptr_eq(&self.boards, boards) {
            self.boards = Arc::clone(boards);
        }
        if self.core.is_none() {
            self.core = core.cloned();
        }
    }

    fn info(&self) -> Option<&BoardInfo> {
        self.boards.iter().find(|b| b.board == self.board)
    }

    pub fn board(&self) -> &str {
        &self.board
    }

    pub fn target_thread(&self) -> Option<u64> {
        self.target_thread
    }

    // ------------------------------------------------------------ open/close --

    /// `open(board, threadNo)`: keeps a draft unless the board changed or it is empty.
    pub fn open_for(
        &mut self,
        board: &str,
        thread_no: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let board_changed = self.board != board;
        self.board = board.to_owned();
        self.context_thread = thread_no;
        let empty = self.comment.read(cx).text().trim().is_empty();
        if !self.open || board_changed || empty {
            self.target_thread = thread_no;
            if board_changed {
                self.reset_captcha(cx);
                self.flag = None;
            }
        }
        self.apply_personas(cx);
        if self.name.read(cx).text().is_empty() && !self.settings.qr_name.is_empty() {
            let n = self.settings.qr_name.clone();
            self.name.update(cx, |i, cx| i.set_text(&n, cx));
        }
        self.open = true;
        self.autohide = false;
        self.start_ticker(cx);
        self.comment.update(cx, |c, cx| c.focus(window, cx));
        cx.notify();
    }

    /// Opens the QR with `bytes` attached and launches the Oekaki editor on it ("Edit image").
    pub fn edit_image(
        &mut self,
        board: &str,
        thread_no: Option<u64>,
        name: &str,
        bytes: Vec<u8>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_for(board, thread_no, window, cx);
        self.attach(name, bytes, cx);
        self.open_oekaki(cx);
    }

    /// `setContext`: the active tab changed while the QR is open.
    pub fn set_context(&mut self, board: &str, thread_no: Option<u64>, cx: &mut Context<Self>) {
        let board_changed = self.board != board;
        self.board = board.to_owned();
        self.context_thread = thread_no;
        if board_changed || self.target_thread != thread_no {
            self.target_thread = thread_no;
            self.reset_captcha(cx);
        }
        if board_changed {
            self.flag = None;
            self.apply_personas(cx);
        }
        cx.notify();
    }

    /// `quotePost`: opens the QR on the post's thread and inserts `>>N` + quoted selection.
    pub fn quote(
        &mut self,
        board: &str,
        thread_no: u64,
        post_no: u64,
        selection: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let empty = self.comment.read(cx).text().trim().is_empty();
        let switching = self.board != board || (empty && self.target_thread != Some(thread_no));
        if switching || self.target_thread.is_none() {
            if self.board != board || self.target_thread != Some(thread_no) {
                self.reset_captcha(cx);
            }
            self.board = board.to_owned();
            self.target_thread = Some(thread_no);
        }
        self.context_thread = Some(thread_no);
        if !self.open {
            self.open_for(board, Some(thread_no), window, cx);
            self.target_thread = Some(thread_no);
        }
        self.comment.update(cx, |c, cx| {
            let mut b = c.buffer.clone();
            insert_quote(&mut b, post_no, selection.as_deref());
            c.set_buffer(b, cx);
            c.focus(window, cx);
        });
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        if let Some(w) = self.web.as_mut() {
            w.hide();
        }
        self.ticker = None;
        self.oekaki = None;
        cx.emit(QrEvent::Close);
        cx.notify();
    }

    /// XT Persistent QR: opened with every board and thread (collapsed with Auto Hide).
    pub fn open_persistent(
        &mut self,
        board: &str,
        thread_no: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.settings.qr_persistent || self.open {
            return;
        }
        self.open_for(board, thread_no, window, cx);
        if self.settings.qr_auto_hide {
            self.autohide = true;
        }
    }

    fn start_ticker(&mut self, cx: &mut Context<Self>) {
        if self.ticker.is_some() {
            return;
        }
        self.ticker = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
                let alive = this.update(cx, |qr, cx| {
                    qr.captcha.tick(now_ms());
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        }));
    }

    /// XT personas: `always` values fill empty fields.
    fn apply_personas(&mut self, cx: &mut Context<Self>) {
        let p = app_core::xt_config::parse_personas(&self.settings.qr_personas, &self.board);
        for (input, always) in [
            (&self.name, p.always_name),
            (&self.email, p.always_email),
            (&self.subject, p.always_sub),
        ] {
            if let Some(v) = always
                && input.read(cx).text().is_empty()
            {
                input.update(cx, |i, cx| i.set_text(&v, cx));
            }
        }
    }

    // --------------------------------------------------------------- hotkeys --

    /// Keybind "Spoiler tags" / "Code tags" / ….
    pub fn insert_tags(&mut self, tag: &str, cx: &mut Context<Self>) {
        let (open, close) = (format!("[{tag}]"), format!("[/{tag}]"));
        self.comment.update(cx, |c, cx| {
            let mut b = c.buffer.clone();
            wrap_selection(&mut b, &open, &close);
            c.set_buffer(b, cx);
        });
    }

    /// Keybind "Toggle sage".
    pub fn toggle_sage(&mut self, cx: &mut Context<Self>) {
        let next = toggle_sage(self.email.read(cx).text());
        self.email.update(cx, |i, cx| i.set_text(&next, cx));
        cx.notify();
    }

    // ----------------------------------------------------------------- files --

    fn attach(&mut self, name: &str, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if bytes.len() as u64 > MAX_UPLOAD_BYTES {
            self.error = Some(PostFailure::Other(format!(
                "{name} is too large ({}).",
                format_size(bytes.len() as u64)
            )));
            cx.notify();
            return;
        }
        let a = Attachment::new(name, bytes, &self.settings, &self.board);
        self.file_name.update(cx, |i, cx| i.set_text(&a.name, cx));
        self.attachment_thumb = None;
        if a.is_image() {
            let bytes = Arc::clone(&a.bytes);
            let handle = cx.global::<crate::Runtime>().0.clone();
            let task = handle.spawn_blocking(move || decode_pic(&bytes, Some((96, 96))));
            cx.spawn(async move |this, cx| {
                if let Ok(Some(pic)) = task.await {
                    let _ = this.update(cx, |qr, cx| {
                        qr.attachment_thumb = Some(pic);
                        cx.notify();
                    });
                }
            })
            .detach();
        }
        self.attachment = Some(a);
        self.error = None;
        cx.notify();
    }

    fn clear_attachment(&mut self, cx: &mut Context<Self>) {
        self.attachment = None;
        self.attachment_thumb = None;
        if !self.settings.qr_remember_spoiler {
            self.spoiler = false;
        }
        self.file_name.update(cx, |i, cx| i.set_text("", cx));
        cx.notify();
    }

    /// Reads dropped / picked files off the UI thread; text files go into the comment (XT).
    fn load_path(&mut self, path: std::path::PathBuf, cx: &mut Context<Self>) {
        let handle = cx.global::<crate::Runtime>().0.clone();
        let task = handle.spawn_blocking(move || {
            let meta = std::fs::metadata(&path).map_err(|e| e.to_string())?;
            if meta.len() > MAX_UPLOAD_BYTES {
                return Err(format!(
                    "{} is too large ({}).",
                    path.display(),
                    format_size(meta.len())
                ));
            }
            let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "file".into());
            Ok((name, bytes))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |qr, cx| match result {
                Ok((name, bytes)) => {
                    if crate::qr_model::guess_mime(&name, &bytes) == "text/plain" {
                        let text = String::from_utf8_lossy(&bytes).into_owned();
                        qr.comment.update(cx, |c, cx| {
                            let mut b = c.buffer.clone();
                            b.end(false);
                            let sep = if b.text.is_empty() { "" } else { "\n" };
                            b.replace_multiline(None, &format!("{sep}{text}"));
                            c.set_buffer(b, cx);
                        });
                    } else {
                        qr.attach(&name, bytes, cx);
                    }
                }
                Err(e) => {
                    qr.error = Some(PostFailure::Other(e));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn pick_file(&mut self, cx: &mut Context<Self>) {
        let dialog = rfd::AsyncFileDialog::new()
            .set_title("Attach a file")
            .add_filter(
                "Images, videos, PDF",
                &["jpg", "jpeg", "png", "gif", "webp", "webm", "mp4", "pdf"],
            )
            .add_filter("All files", &["*"]);
        cx.spawn(async move |this, cx| {
            if let Some(file) = dialog.pick_file().await {
                let path = file.path().to_path_buf();
                let _ = this.update(cx, |qr, cx| qr.load_path(path, cx));
            }
        })
        .detach();
    }

    /// `Ctrl+V` with an image on the clipboard (`arboard`): attach it as a PNG named after
    /// XT's `pastedname`. Returns whether an image was found.
    fn paste_image(&mut self, cx: &mut Context<Self>) -> bool {
        let Ok(mut clip) = arboard::Clipboard::new() else {
            return false;
        };
        if clip.get_text().is_ok_and(|t| !t.is_empty()) {
            return false;
        }
        let Ok(image) = clip.get_image() else {
            return false;
        };
        let (w, h) = (image.width as u32, image.height as u32);
        let rgba = image.bytes.into_owned();
        let name =
            app_core::xt_config::pasted_file_name(&self.settings.qr_pasted_name, "image/png");
        let handle = cx.global::<crate::Runtime>().0.clone();
        let task = handle.spawn_blocking(move || crate::qr_model::encode_png(w, h, &rgba));
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |qr, cx| match result {
                Ok(png) => {
                    qr.attach(&name, png, cx);
                    cx.emit(QrEvent::Toast(
                        "Pasted image attached to Quick Reply".into(),
                        false,
                    ));
                }
                Err(e) => {
                    qr.error = Some(PostFailure::Other(format!("Could not paste image: {e}")));
                    cx.notify();
                }
            });
        })
        .detach();
        true
    }

    fn open_oekaki(&mut self, cx: &mut Context<Self>) {
        let source = self
            .attachment
            .as_ref()
            .filter(|a| a.is_image())
            .map(|a| Arc::clone(&a.bytes));
        let palette = self.palette;
        let view = cx.new(|_| OekakiView::new(source.as_deref().map(|v| v.as_slice()), palette));
        let sub = cx.subscribe(&view, |this, _, e: &OekakiEvent, cx| {
            if let OekakiEvent::Done(png) = e {
                let name = match this.attachment.as_ref() {
                    Some(a) => {
                        let stem = a.name.rsplit_once('.').map_or(a.name.as_str(), |s| s.0);
                        format!("{stem}.png")
                    }
                    None => "oekaki.png".into(),
                };
                this.attach(&name, png.clone(), cx);
            }
            this.oekaki = None;
            cx.notify();
        });
        self.oekaki = Some((view, sub));
        cx.notify();
    }

    // --------------------------------------------------------------- captcha --

    fn reset_captcha(&mut self, cx: &mut Context<Self>) {
        let cooldown = self.captcha.cooldown_until_ms;
        self.captcha = CaptchaSession {
            cooldown_until_ms: cooldown,
            ..CaptchaSession::default()
        };
        self.captcha_pics = CaptchaPics::default();
        self.captcha_text.update(cx, |i, cx| i.set_text("", cx));
    }

    fn thread_url(&self) -> String {
        match self.target_thread {
            Some(t) => format!("https://boards.4chan.org/{}/thread/{t}", self.board),
            None => format!("https://boards.4chan.org/{}/", self.board),
        }
    }

    /// "Get Captcha": one request, only on click. `force` (`Shift+Click`) skips a `pcd` wait
    /// once 4chan's short button cooldown (`cd`) has elapsed.
    fn load_captcha(&mut self, force: bool, cx: &mut Context<Self>) {
        let now = now_ms();
        if self.captcha_loading
            || self.captcha.reload_cooldown_secs(now) > 0
            || (!force && self.captcha.wait_left_secs(now) > 0)
        {
            return;
        }
        let Some(core) = self.core.clone() else {
            self.error = Some(PostFailure::Other("Still starting up…".into()));
            cx.notify();
            return;
        };
        let Some(client) = self.target.client(&core.chan) else {
            if let PostTarget::Disabled(why) = &self.target {
                self.error = Some(PostFailure::Other(why.clone()));
            }
            cx.notify();
            return;
        };
        self.error = None;
        if let Some(w) = self.web.as_mut() {
            w.hide();
        }
        self.web_area.set(None);
        if client.has_pass() {
            self.captcha = CaptchaSession::pass();
            cx.notify();
            return;
        }
        self.captcha_loading = true;
        self.reset_captcha(cx);
        let board = self.board.clone();
        let thread = self.target_thread;
        let ticket = Some(self.settings.captcha_ticket.clone()).filter(|t| !t.is_empty());
        if self.web_origins().is_some() {
            // 4chan only serves captchas to a browser: load its own captcha frame in the
            // webview; the challenge comes back through `on_web_msg`.
            self.captcha.phase = CaptchaPhase::Loading;
            let sys = self.web_origins().map(|o| o.1).unwrap_or_default();
            let url = crate::captcha_web::captcha_url(&sys, &board, thread);
            let page = self.web_page();
            self.with_web(WebAction::Captcha { page, url }, cx);
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(45))
                    .await;
                let _ = this.update(cx, |qr, cx| {
                    if qr.captcha_loading && qr.captcha.phase == CaptchaPhase::Loading {
                        qr.captcha_loading = false;
                        qr.captcha.phase = CaptchaPhase::Error(
                            "4chan's captcha did not load. Check your connection and try again."
                                .into(),
                        );
                        cx.notify();
                    }
                });
            })
            .detach();
            cx.notify();
            return;
        }
        let handle = cx.global::<crate::Runtime>().0.clone();
        let task = crate::runtime::spawn_on(&handle, async move {
            let ch = client
                .fetch_captcha(&board, thread, ticket.as_deref())
                .await
                .map_err(|e| app_core::service::format_chan_error(&e))?;
            let has_pass = client.has_pass();
            let pics = tokio::task::spawn_blocking({
                let ch = ch.clone();
                move || captcha_pics(&ch)
            })
            .await
            .unwrap_or_default();
            Ok::<_, String>((ch, has_pass, pics))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |qr, cx| {
                qr.captcha_loading = false;
                match result {
                    Ok((ch, has_pass, pics)) => {
                        if ch.clear_ticket {
                            cx.emit(QrEvent::Persist(QrSetting::CaptchaTicket(String::new())));
                        } else if let Some(t) = ch.ticket.as_deref().map(str::trim)
                            && !t.is_empty()
                        {
                            cx.emit(QrEvent::Persist(QrSetting::CaptchaTicket(t.to_owned())));
                        }
                        qr.captcha = CaptchaSession::from_challenge(&ch, has_pass, now_ms());
                        qr.captcha_pics = pics;
                    }
                    Err(e) => {
                        qr.captcha.phase =
                            CaptchaPhase::Error(format!("Captcha request failed: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn captcha_input(&mut self, input: CaptchaInput, cx: &mut Context<Self>) {
        let was_done = self.captcha.just_completed_tasks();
        self.captcha.input(input);
        if !was_done && self.captcha.just_completed_tasks() {
            self.post_on_completion(cx);
        }
        cx.notify();
    }

    /// XT "Post on Captcha Completion": after the person finished the captcha.
    fn post_on_completion(&mut self, cx: &mut Context<Self>) {
        if self.settings.qr_post_on_captcha
            && !self.submitting
            && (!self.comment.read(cx).text().trim().is_empty() || self.attachment.is_some())
        {
            self.submit(false, cx);
        }
    }

    fn on_slider_key(&mut self, e: &KeyDownEvent, _w: &mut Window, cx: &mut Context<Self>) {
        let ks = &e.keystroke;
        let Some(max) = self.captcha.slider_max() else {
            return;
        };
        if matches!(ks.key.as_str(), "space" | "enter")
            && matches!(self.captcha.phase, CaptchaPhase::Tasks { .. })
        {
            self.captcha_input(CaptchaInput::CommitTask, cx);
            cx.stop_propagation();
            return;
        }
        if let Some(v) = slider_key_step(
            self.captcha.slider_value(),
            max,
            &ks.key,
            ks.modifiers.shift,
        ) {
            self.captcha_input(CaptchaInput::Slide(v), cx);
            cx.stop_propagation();
        }
    }

    fn slide_to(&mut self, x: Pixels, bounds: Bounds<Pixels>, cx: &mut Context<Self>) {
        let Some(max) = self.captcha.slider_max() else {
            return;
        };
        let half = THUMB_W / 2.0;
        let v = slider_value_at(
            f32::from(x),
            f32::from(bounds.left()) + half,
            f32::from(bounds.size.width) - THUMB_W,
            max,
        );
        self.captcha_input(CaptchaInput::Slide(v), cx);
    }

    fn step_slider(&mut self, delta: i32, cx: &mut Context<Self>) {
        let Some(max) = self.captcha.slider_max() else {
            return;
        };
        let cur = self.captcha.slider_value() as i64;
        let next = (cur + i64::from(delta)).clamp(0, i64::from(max)) as u32;
        self.captcha_input(CaptchaInput::Slide(next), cx);
    }

    fn on_captcha_scroll(
        &mut self,
        e: &gpui::ScrollEvent,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let d = e.delta.pixel_delta(px(24.0));
        let dy = d.y.as_f32();
        let dx = d.x.as_f32();
        let step = if dy < 0.0 || dx > 0.0 {
            1
        } else if dy > 0.0 || dx < 0.0 {
            -1
        } else {
            return;
        };
        self.step_slider(step, cx);
        cx.stop_propagation();
    }

    // ------------------------------------------------------------ captcha web --

    /// `(page origin, posting host)` for the captcha webview: 4chan, or the local mock (both
    /// roles) in development. `None` while posting is switched off.
    fn web_origins(&self) -> Option<(String, String)> {
        match &self.target {
            PostTarget::Real => Some((BOARDS_ORIGIN.into(), SYS_ORIGIN.into())),
            PostTarget::Mock(url) => Some((url.clone(), url.clone())),
            PostTarget::Disabled(_) => None,
        }
    }

    fn web_page(&self) -> String {
        let origin = self.web_origins().map(|o| o.0).unwrap_or_default();
        crate::captcha_web::page_url(&origin, &self.board, self.target_thread)
    }

    /// Runs `action` in the captcha webview, starting it first if needed.
    fn with_web(&mut self, action: WebAction, cx: &mut Context<Self>) {
        if let Some(web) = self.web.as_mut() {
            apply_web(web, action);
            return;
        }
        self.web_queue.push(action);
        if self.web_starting {
            return;
        }
        let (Some(hwnd), Some(data_dir)) = (self.hwnd, crate::paths::data_dir()) else {
            self.web_failed("Phoenix's window is not ready yet; try again.".into(), cx);
            return;
        };
        self.web_starting = true;
        let page = self.web_page();
        let sys = self.web_origins().map(|o| o.1).unwrap_or_default();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        self.web_rx = Some(cx.spawn(async move |this, cx| {
            while let Some(m) = rx.recv().await {
                if this.update(cx, |qr, cx| qr.on_web_msg(m, cx)).is_err() {
                    break;
                }
            }
        }));
        // Started from a task, outside any update: WebView2 pumps window messages while it
        // starts.
        cx.spawn(async move |this, cx| {
            let web = CaptchaWeb::new(hwnd, &data_dir, &sys, &page, move |m| {
                let _ = tx.send(m);
            });
            let _ = this.update(cx, |qr, cx| {
                qr.web_starting = false;
                match web {
                    Ok(mut w) => {
                        for a in qr.web_queue.drain(..) {
                            apply_web(&mut w, a);
                        }
                        qr.web = Some(w);
                    }
                    Err(e) => qr.web_failed(e, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens a `sys.4chan.org` verification / sign-in URL inside Phoenix's embedded WebView2
    /// so cookies (`_ev1`, 4chan Pass) stay in `<data dir>/webview`.
    fn open_signin(&mut self, url: &str, cx: &mut Context<Self>) {
        let Some((_, sys)) = self.web_origins() else {
            return;
        };
        let url = url.trim();
        if !is_same_origin(url, &sys) {
            self.error = Some(PostFailure::Other(format!(
                "Verification link must start with {sys}/"
            )));
            cx.notify();
            return;
        }
        self.captcha_loading = false;
        self.error = None;
        self.web_area.set(None);
        self.captcha.phase = CaptchaPhase::SignIn {
            url: url.to_owned(),
        };
        self.signin_url.update(cx, |i, cx| i.set_text("", cx));
        self.with_web(
            WebAction::OpenUrl {
                url: url.to_owned(),
            },
            cx,
        );
        cx.notify();
    }

    fn navigate_signin(&mut self, raw: &str, cx: &mut Context<Self>) {
        let url = raw.trim();
        if url.is_empty() {
            return;
        }
        self.open_signin(url, cx);
    }

    fn finish_signin(&mut self, reload: bool, cx: &mut Context<Self>) {
        if let Some(w) = self.web.as_mut() {
            w.hide();
        }
        self.web_area.set(None);
        self.reset_captcha(cx);
        if reload {
            self.captcha.cooldown_until_ms = 0;
            self.load_captcha(true, cx);
        } else {
            cx.notify();
        }
    }

    /// Gives the QR Phoenix's window before it has rendered (deletions from the post menu).
    pub fn set_hwnd(&mut self, hwnd: Option<isize>) {
        if self.hwnd.is_none() {
            self.hwnd = hwnd;
        }
    }

    /// Sends a user deletion (XT's Delete link) from the webview's 4chan page, as a browser
    /// would. `None` when posting is switched off.
    pub fn delete_via_web(
        &mut self,
        board: &str,
        post_no: u64,
        file_only: bool,
        pwd: &str,
        cx: &mut Context<Self>,
    ) -> Option<DeleteReply> {
        let (origin, sys) = self.web_origins()?;
        let core = self.core.clone()?;
        let (content_type, body) = core.chan.delete_body(post_no, file_only, pwd);
        self.web_delete_seq += 1;
        let tag = format!("delete:{}", self.web_delete_seq);
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.web_deletes.insert(tag.clone(), tx);
        let on_boards = self.web.as_ref().is_some_and(|w| w.is_on_origin(&origin));
        let starting_boards =
            self.web_starting && !matches!(self.captcha.phase, CaptchaPhase::SignIn { .. });
        let page = if on_boards || starting_boards {
            None
        } else {
            Some(crate::captcha_web::page_url(&origin, board, None))
        };
        let action = WebAction::Post {
            page,
            url: format!("{sys}/{board}/imgboard.php"),
            content_type,
            body,
            tag,
        };
        self.with_web(action, cx);
        Some(rx)
    }

    fn web_failed(&mut self, message: String, cx: &mut Context<Self>) {
        self.web_queue.clear();
        for (_, tx) in self.web_deletes.drain() {
            let _ = tx.send(Err(chan_api::PostError::Network(message.clone())));
        }
        if self.captcha_loading {
            self.captcha_loading = false;
            self.captcha.phase = CaptchaPhase::Error(message.clone());
        }
        if self.web_post.take().is_some() {
            self.submitting = false;
            self.error = Some(PostFailure::Other(message));
        }
        cx.notify();
    }

    fn on_web_msg(&mut self, msg: WebMsg, cx: &mut Context<Self>) {
        match msg {
            WebMsg::Ready => {
                if let Some(w) = self.web.as_mut() {
                    w.on_ready();
                }
            }
            WebMsg::Check => {
                if self.captcha_loading {
                    self.captcha_loading = false;
                    self.captcha.phase = CaptchaPhase::Verifying;
                }
            }
            WebMsg::Error { message } => {
                if self.captcha_loading || self.captcha.phase == CaptchaPhase::Verifying {
                    self.captcha_loading = false;
                    self.captcha.phase = CaptchaPhase::Error(message);
                }
            }
            WebMsg::Challenge { json } => {
                if !self.captcha_loading && self.captcha.phase != CaptchaPhase::Verifying {
                    return;
                }
                self.captcha_loading = false;
                match chan_api::parse_captcha_body(&json) {
                    Ok(ch) => {
                        if ch.clear_ticket {
                            cx.emit(QrEvent::Persist(QrSetting::CaptchaTicket(String::new())));
                        } else if let Some(t) = ch.ticket.as_deref().map(str::trim)
                            && !t.is_empty()
                        {
                            cx.emit(QrEvent::Persist(QrSetting::CaptchaTicket(t.to_owned())));
                        }
                        self.captcha_pics = captcha_pics(&ch);
                        self.captcha = CaptchaSession::from_challenge(&ch, false, now_ms());
                    }
                    Err(e) => {
                        self.captcha.phase =
                            CaptchaPhase::Error(format!("4chan's captcha could not be read: {e}"));
                    }
                }
            }
            WebMsg::Post {
                status,
                html,
                error,
                tag,
            } if tag.starts_with("delete:") => {
                if let Some(tx) = self.web_deletes.remove(&tag) {
                    let result = if status == 0 {
                        Err(chan_api::PostError::Network(error.unwrap_or_else(|| {
                            "4chan's answer could not be read".into()
                        })))
                    } else {
                        chan_api::parse_delete_status(status, &html)
                    };
                    let _ = tx.send(result);
                }
            }
            WebMsg::Post {
                status,
                html,
                error,
                ..
            } => {
                let Some(draft) = self.web_post.take() else {
                    return;
                };
                self.submitting = false;
                let result = if status == 0 {
                    Err(chan_api::PostError::Network(error.unwrap_or_else(|| {
                        "4chan's answer could not be read; check the thread, the post may have \
                         gone through."
                            .into()
                    })))
                } else {
                    chan_api::parse_post_status(&draft.board, status, &html)
                };
                match result {
                    Ok(ok) => {
                        if let Some(core) = self.core.as_ref()
                            && let Err(e) =
                                core.store
                                    .add_your_post(&ok.board, ok.thread_no, ok.post_no)
                        {
                            eprintln!("[phoenix-gui] could not record (You) post: {e}");
                        }
                        self.on_posted(ok, draft, cx);
                    }
                    Err(e) => self.on_failed(classify_post_error(&e), cx),
                }
            }
        }
        cx.notify();
    }

    fn web_overlay_active(&self) -> bool {
        self.open
            && matches!(
                self.captcha.phase,
                CaptchaPhase::Verifying | CaptchaPhase::SignIn { .. }
            )
    }

    /// Shows the webview over the captcha area while a Cloudflare check or in-app sign-in is up,
    /// else hides it and clears any stale bounds.
    fn sync_web_view(&mut self) {
        if !self.web_overlay_active() {
            self.web_area.set(None);
            if let Some(web) = self.web.as_mut() {
                web.hide();
            }
            return;
        }
        let Some(web) = self.web.as_mut() else {
            return;
        };
        match self.web_area.get() {
            Some(b) => {
                web.show_at((
                    b.origin.x / px(1.0),
                    b.origin.y / px(1.0),
                    b.size.width / px(1.0),
                    b.size.height / px(1.0),
                ));
            }
            None => web.hide(),
        }
    }

    // ---------------------------------------------------------------- submit --

    fn cooldown_left(&self, cx: &App) -> u64 {
        let custom =
            app_core::xt_config::custom_cooldown_left(&self.settings, self.last_post_ms, now_ms());
        let has_file = self.attachment.is_some();
        let _ = cx;
        remaining_cooldown_secs(
            self.cooldowns.get(&self.board),
            self.info().and_then(|i| i.cooldowns.as_ref()),
            self.target_thread.is_none(),
            has_file,
            custom,
            now_ms(),
        )
    }

    fn draft(&self, cx: &App) -> QrDraft {
        QrDraft {
            board: self.board.clone(),
            thread_no: self.target_thread,
            name: self.name.read(cx).text().to_owned(),
            email: self.email.read(cx).text().to_owned(),
            subject: self.subject.read(cx).text().to_owned(),
            comment: self.comment.read(cx).text().to_owned(),
            spoiler: self.spoiler,
            flag: self.flag.clone(),
            attachment: self.attachment.clone(),
        }
    }

    /// Post (`force` = Shift+Click / Ctrl+Shift+Enter: skip the local checks).
    pub fn submit(&mut self, force: bool, cx: &mut Context<Self>) {
        if self.submitting {
            return;
        }
        self.error = None;
        self.notice = None;
        let draft = self.draft(cx);
        let answer = self.captcha.answer();
        if !force
            && let Err(msg) = validate(
                &draft,
                self.info(),
                answer.is_some(),
                self.cooldown_left(cx),
            )
        {
            self.error = Some(PostFailure::Other(msg));
            cx.notify();
            return;
        }
        let Some(core) = self.core.clone() else {
            self.error = Some(PostFailure::Other("Still starting up…".into()));
            cx.notify();
            return;
        };
        let Some(client) = self.target.client(&core.chan) else {
            if let PostTarget::Disabled(why) = &self.target {
                self.error = Some(PostFailure::Other(why.clone()));
            }
            cx.notify();
            return;
        };
        let (t_ch, t_resp) = answer.unwrap_or((None, None));
        let req = build_request(&draft, self.info(), &self.settings, t_ch, t_resp);
        if let Some((_, sys)) = self.web_origins() {
            // Sent from the webview's 4chan page, as a browser would (see `crate::captcha_web`).
            match client.post_body(&req) {
                Ok((content_type, body)) => {
                    self.submitting = true;
                    self.web_post = Some(draft);
                    let action = WebAction::Post {
                        page: Some(self.web_page()),
                        url: format!("{sys}/{}/post", req.board),
                        content_type,
                        body,
                        tag: "post".into(),
                    };
                    self.with_web(action, cx);
                }
                Err(e) => self.on_failed(classify_post_error(&e), cx),
            }
            cx.notify();
            return;
        }
        self.submitting = true;
        let store = Arc::clone(&core.store);
        let handle = cx.global::<crate::Runtime>().0.clone();
        let task = crate::runtime::spawn_on(&handle, submit_and_record(client, Some(store), req));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |qr, cx| {
                qr.submitting = false;
                match result {
                    Ok(Ok(ok)) => qr.on_posted(ok, draft, cx),
                    Ok(Err(e)) => qr.on_failed(classify_post_error(&e), cx),
                    Err(e) => qr.on_failed(PostFailure::Other(e.to_string()), cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn on_posted(&mut self, ok: PostSuccess, draft: QrDraft, cx: &mut Context<Self>) {
        let now = now_ms();
        self.cooldowns
            .entry(self.board.clone())
            .or_default()
            .record_post(ok.is_reply, draft.attachment.is_some(), now);
        self.last_post_ms = now;
        let forced_anon = self.info().and_then(|i| i.forced_anon) == Some(1);
        let name = draft.name.trim().to_owned();
        if !forced_anon && name != self.settings.qr_name {
            cx.emit(QrEvent::Persist(QrSetting::Name(name)));
        }
        self.comment.update(cx, |c, cx| c.set_text("", cx));
        self.subject.update(cx, |i, cx| i.set_text("", cx));
        let spoiler = self.spoiler;
        self.clear_attachment(cx);
        if self.settings.qr_remember_spoiler {
            self.spoiler = spoiler;
        }
        self.reset_captcha(cx);
        self.notice = Some(format!("Posted No.{} (/{}/)", ok.post_no, ok.board));
        cx.emit(QrEvent::Posted {
            result: ok,
            subject: draft.subject.trim().to_owned(),
            comment: draft.comment,
        });
        if !self.settings.qr_persistent {
            self.close(cx);
        } else if self.settings.qr_auto_hide {
            self.autohide = true;
        }
    }

    fn on_failed(&mut self, f: PostFailure, cx: &mut Context<Self>) {
        if let PostFailure::Cooldown {
            wait_secs: Some(s), ..
        } = &f
        {
            self.cooldowns
                .entry(self.board.clone())
                .or_default()
                .record_server_wait(*s, now_ms());
        }
        if f.resets_captcha() {
            self.reset_captcha(cx);
        }
        let captcha_error = matches!(f, PostFailure::Captcha(_));
        // A wrong, expired or outdated captcha is used up: fetch the next one right away,
        // keeping everything else in the form (only a confirmed post clears it).
        if captcha_error && self.web_origins().is_some() {
            self.load_captcha(true, cx);
        }
        self.error = Some(f);
    }

    // ------------------------------------------------------------- drag/move --

    fn on_move_drag(
        &mut self,
        e: &DragMoveEvent<MoveDrag>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let grab = *self.grab.get_or_insert_with(|| {
            let press = self.press.unwrap_or(e.event.position);
            point(press.x - e.bounds.left(), press.y - e.bounds.top())
        });
        let vp = window.viewport_size();
        let w = e.bounds.size.width;
        let x = (e.event.position.x - grab.x).clamp(px(0.), (vp.width - w).max(px(0.)));
        let y = (e.event.position.y - grab.y).clamp(px(0.), (vp.height - px(24.)).max(px(0.)));
        self.pos = Some(point(x, y));
        cx.notify();
    }

    fn on_resize_drag(
        &mut self,
        e: &DragMoveEvent<ResizeDrag>,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (start, size) = *self
            .resize_start
            .get_or_insert((e.event.position, self.comment_size));
        let dx = f32::from(e.event.position.x - start.x);
        let dy = f32::from(e.event.position.y - start.y);
        self.comment_size = (
            (size.0 + dx).clamp(MIN_COMMENT_W, 900.0),
            (size.1 + dy).clamp(MIN_COMMENT_H, 700.0),
        );
        self.resized = true;
        cx.notify();
    }

    fn on_slider_drag(
        &mut self,
        e: &DragMoveEvent<SliderDrag>,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.slide_to(e.event.position.x, e.bounds, cx);
    }

    fn end_drags(&mut self, cx: &mut Context<Self>) {
        self.grab = None;
        self.press = None;
        self.resize_start = None;
        if std::mem::take(&mut self.resized) && self.settings.qr_remember_size {
            let (w, h) = self.comment_size;
            cx.emit(QrEvent::Persist(QrSetting::Size(format!(
                "{}px {}px",
                w.round(),
                h.round()
            ))));
        }
    }
}

/// `qr_size` = `"320px 110px"`.
pub fn parse_size(s: &str) -> Option<(f32, f32)> {
    let mut it = s
        .split_whitespace()
        .map(|v| v.trim_end_matches("px").parse::<f32>());
    match (it.next(), it.next()) {
        (Some(Ok(w)), Some(Ok(h))) => Some((w.max(MIN_COMMENT_W), h.max(MIN_COMMENT_H))),
        _ => None,
    }
}

// -------------------------------------------------------------------- render --

fn btn(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    p: &'static ThemePalette,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id.into())
        .flex_none()
        .px(px(6.0))
        .py(px(1.0))
        .border_1()
        .border_color(p.border_input.to_gpui())
        .bg(p.bg_button.to_gpui())
        .text_color(p.text_primary.to_gpui())
        .cursor_pointer()
        .hover(|s| s.bg(p.bg_hover.to_gpui()))
        .child(label.into())
}

fn field(input: &Entity<TextInput>, p: &'static ThemePalette) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .h(px(20.0))
        .px(px(3.0))
        .bg(p.bg_input.to_gpui())
        .border_1()
        .border_color(p.border_input.to_gpui())
        .child(input.clone())
}

fn pic(p: &Pic) -> gpui::Img {
    img(Arc::clone(&p.image))
        .w(px(p.w as f32))
        .h(px(p.h as f32))
        .flex_none()
}

fn pic_fit(p: &Pic, max_w: f32) -> gpui::Img {
    let (w, h) = if p.w as f32 > max_w && p.w > 0 {
        let scale = max_w / p.w as f32;
        (max_w, p.h as f32 * scale)
    } else {
        (p.w as f32, p.h as f32)
    };
    img(Arc::clone(&p.image)).w(px(w)).h(px(h)).flex_none()
}

impl QuickReply {
    fn render_header(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        let hide_select = self.context_thread.is_some() && !self.settings.qr_new_thread_option;
        let title = match (hide_select, self.target_thread) {
            (true, Some(t)) => format!("/{}/ Reply to Thread No.{t}", self.board),
            _ => format!("/{}/", self.board),
        };
        let mut row = div()
            .id("qr-header")
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .px(px(4.0))
            .py(px(2.0))
            .bg(p.bg_header.to_gpui())
            .border_b_1()
            .border_color(p.border_strong.to_gpui())
            .cursor_move()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, _, _| {
                    this.press = Some(e.position);
                    this.grab = None;
                }),
            )
            .on_drag(MoveDrag, |_, _, _, cx| cx.new(|_| NoPreview))
            .child(
                div()
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(p.text_subject.to_gpui())
                    .child(title),
            );
        if !hide_select {
            let label = match self.target_thread {
                Some(t) => format!("Thread #{t} ▾"),
                None => "New Thread ▾".into(),
            };
            row = row.child(
                btn("qr-target", label, p)
                    .tooltip(tooltip(
                        "Reply target: click to switch between the thread and a new thread",
                        p,
                    ))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let mut options: Vec<Option<u64>> = Vec::new();
                        if let Some(c) = this.context_thread {
                            options.push(Some(c));
                        }
                        if let Some(t) = this.target_thread
                            && !options.contains(&Some(t))
                        {
                            options.push(Some(t));
                        }
                        options.push(None);
                        let i = options
                            .iter()
                            .position(|o| *o == this.target_thread)
                            .unwrap_or(0);
                        this.target_thread = options[(i + 1) % options.len()];
                        this.reset_captcha(cx);
                        cx.notify();
                    })),
            );
        }
        row = row.child(div().flex_1());
        if self.settings.qr_custom_cooldown > 0 {
            let on = self.settings.qr_custom_cooldown_enabled;
            row = row.child(
                btn("qr-cd", "\u{23F1}", p)
                    .when(on, |b| b.border_color(p.border_highlight.to_gpui()))
                    .tooltip(tooltip(
                        format!(
                            "Custom cooldown: {} s ({})",
                            self.settings.qr_custom_cooldown,
                            if on { "on" } else { "off" }
                        ),
                        p,
                    ))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(QrEvent::Persist(QrSetting::CustomCooldownEnabled(!on)));
                    })),
            );
        }
        if self.settings.qr_persistent {
            row = row.child(
                btn("qr-autohide", "\u{25BE}", p)
                    .when(self.autohide, |b| {
                        b.border_color(p.border_highlight.to_gpui())
                    })
                    .tooltip(tooltip(
                        "Auto-hide: show only the header until you hover the Quick Reply",
                        p,
                    ))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.autohide = !this.autohide;
                        cx.notify();
                    })),
            );
        }
        row.child(
            btn("qr-close", "×", p)
                .tooltip(tooltip("Close Quick Reply ( Esc )", p))
                .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
        )
        .into_any_element()
    }

    fn render_personas(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette;
        let personas = app_core::xt_config::parse_personas(&self.settings.qr_personas, &self.board);
        let groups: Vec<(&'static str, Vec<String>, Entity<TextInput>)> = vec![
            ("Name", personas.names, self.name.clone()),
            ("Options", personas.emails, self.email.clone()),
            ("Subject", personas.subs, self.subject.clone()),
        ];
        let mut row = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(3.0))
            .items_center();
        let mut any = false;
        for (gi, (label, values, input)) in groups.into_iter().enumerate() {
            if values.is_empty() {
                continue;
            }
            any = true;
            row = row.child(
                div()
                    .text_color(p.text_muted.to_gpui())
                    .child(format!("{label}:")),
            );
            for (vi, v) in values.into_iter().enumerate() {
                let input = input.clone();
                let shown = if v.is_empty() {
                    "(empty)".to_owned()
                } else {
                    v.clone()
                };
                row = row.child(btn(("qr-persona", gi * 1000 + vi), shown, p).on_click(
                    cx.listener(move |_, _, _, cx| {
                        input.update(cx, |i, cx| i.set_text(&v, cx));
                        cx.notify();
                    }),
                ));
            }
        }
        any.then(|| row.into_any_element())
    }

    fn render_slider(&self, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        let max = self.captcha.slider_max().unwrap_or(0);
        let value = self.captcha.slider_value();
        let left = thumb_left(value, max, width, THUMB_W);
        let fill_w = (left + THUMB_W / 2.0).clamp(0.0, width);
        let bounds_cell = Rc::clone(&self.slider_bounds);
        let focused = self.slider_focus.clone();
        div()
            .id("qr-slider")
            .relative()
            .w(px(width))
            .h(px(18.0))
            .flex_none()
            .track_focus(&self.slider_focus)
            .on_key_down(cx.listener(Self::on_slider_key))
            .on_scroll(cx.listener(Self::on_captcha_scroll))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    window.focus(&focused, cx);
                    if let Some(b) = this.slider_bounds.get() {
                        this.slide_to(e.position.x, b, cx);
                    }
                }),
            )
            .on_drag(SliderDrag, |_, _, _, cx| cx.new(|_| NoPreview))
            .on_drag_move(cx.listener(Self::on_slider_drag))
            .cursor_pointer()
            .child(
                canvas(move |b, _, _| bounds_cell.set(Some(b)), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(6.0))
                    .h(px(6.0))
                    .rounded(px(3.0))
                    .bg(p.bg_input.to_gpui())
                    .border_1()
                    .border_color(p.border_select.to_gpui()),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(7.0))
                    .w(px(fill_w))
                    .h(px(4.0))
                    .rounded(px(2.0))
                    .bg(p.border_highlight.to_gpui()),
            )
            .child(
                div()
                    .absolute()
                    .top(px(1.0))
                    .left(px(left))
                    .w(px(THUMB_W))
                    .h(px(16.0))
                    .rounded(px(2.0))
                    .bg(p.border_highlight.to_gpui())
                    .border_1()
                    .border_color(p.text_primary.to_gpui()),
            )
            .into_any_element()
    }

    fn render_captcha(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        let now = now_ms();
        let cd = self.captcha.reload_cooldown_secs(now);
        let wait = self.captcha.wait_left_secs(now);
        let blocked = cd.max(wait);
        let label = if self.captcha_loading {
            "Loading…".to_owned()
        } else if wait > 0 {
            format!("Wait ({blocked}s)")
        } else if cd > 0 {
            format!("Get Captcha ({cd}s)")
        } else if matches!(self.captcha.phase, CaptchaPhase::Idle) {
            "Get Captcha".to_owned()
        } else {
            "Reload Captcha".to_owned()
        };
        let mut get_btn = btn("qr-get-captcha", label, p)
            .when(blocked > 0 || self.captcha_loading, |b| b.opacity(0.65))
            .on_click(cx.listener(|this, e: &gpui::ClickEvent, _, cx| {
                this.load_captcha(e.modifiers().shift, cx)
            }));
        if wait > 0 {
            get_btn = get_btn.tooltip(tooltip(
                format!("Waiting for 4chan's cooldown ({wait}s left). Shift+Click to try anyway."),
                p,
            ));
        }
        let mut top = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .child(get_btn);
        if let Some(ttl) = self.captcha.ttl_left_secs(now) {
            top = top.child(
                div()
                    .text_color(if ttl <= 15 {
                        p.text_error.to_gpui()
                    } else {
                        p.text_muted.to_gpui()
                    })
                    .child(format!("TTL: {ttl}s")),
            );
        }
        let mut body = div().flex().flex_col().gap(px(4.0)).child(top);
        let open_browser = |id: &'static str, cx: &mut Context<Self>, this: &Self| {
            let url = this.thread_url();
            btn(id, "Open in browser", p).on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(QrEvent::OpenUrl(url.clone()));
            }))
        };
        let muted = |t: String| div().text_color(p.text_muted.to_gpui()).child(t);
        let ok = |t: &str| div().text_color(p.text_quote.to_gpui()).child(t.to_owned());
        match self.captcha.phase.clone() {
            CaptchaPhase::Idle | CaptchaPhase::Loading => {}
            CaptchaPhase::Verifying => {
                let cell = Rc::clone(&self.web_area);
                body = body
                    .child(muted(
                        "Cloudflare is checking the connection before 4chan's captcha. \
                         Complete its check below (tick the box if it shows one)."
                            .into(),
                    ))
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .h(px(240.0))
                            .bg(p.bg_input.to_gpui())
                            .child(
                                canvas(
                                    move |b, window, _| {
                                        if cell.replace(Some(b)) != Some(b) {
                                            window.refresh();
                                        }
                                    },
                                    |_, _, _, _| {},
                                )
                                .absolute()
                                .size_full(),
                            ),
                    );
            }
            CaptchaPhase::SignIn { .. } => {
                let cell = Rc::clone(&self.web_area);
                body = body
                    .child(muted(
                        "Verify your email or sign in below. If 4chan emails you a link, \
                         paste it here so the cookie is saved in Phoenix:"
                            .into(),
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .child(field(&self.signin_url, p))
                            .child(btn("qr-signin-go", "Go", p).on_click(cx.listener(
                                |this, _, _, cx| {
                                    let url = this.signin_url.read(cx).text().to_owned();
                                    this.navigate_signin(&url, cx);
                                },
                            ))),
                    )
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .h(px(280.0))
                            .bg(p.bg_input.to_gpui())
                            .border_1()
                            .border_color(p.border_input.to_gpui())
                            .child(
                                canvas(
                                    move |b, window, _| {
                                        if cell.replace(Some(b)) != Some(b) {
                                            window.refresh();
                                        }
                                    },
                                    |_, _, _, _| {},
                                )
                                .absolute()
                                .size_full(),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                btn("qr-signin-done", "Done — Reload Captcha", p)
                                    .border_color(p.border_highlight.to_gpui())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.finish_signin(true, cx);
                                    })),
                            )
                            .child(btn("qr-signin-cancel", "Cancel", p).on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.finish_signin(false, cx);
                                },
                            ))),
                    );
            }
            CaptchaPhase::NeedsBrowser { reason } => {
                body =
                    body.child(muted(reason))
                        .child(open_browser("qr-captcha-browser", cx, self));
            }
            CaptchaPhase::Unsupported { reason } => {
                body =
                    body.child(muted(reason))
                        .child(open_browser("qr-captcha-browser", cx, self));
            }
            CaptchaPhase::Wait {
                message,
                link,
                until_ms,
            } => {
                let left = until_ms.saturating_sub(now).div_ceil(1000);
                body = body.child(muted(if left > 0 {
                    format!("{message} ({left}s)")
                } else {
                    "You can now request a captcha.".into()
                }));
                if let Some(url) = link {
                    let in_app = self
                        .web_origins()
                        .is_some_and(|(_, sys)| is_same_origin(&url, &sys));
                    if in_app {
                        body = body.child(
                            btn("qr-verify-email", "Verify email in Phoenix", p)
                                .border_color(p.border_highlight.to_gpui())
                                .tooltip(tooltip(
                                    "Open 4chan's email verification inside Phoenix so the \
                                     session cookie is saved here",
                                    p,
                                ))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.open_signin(&url, cx);
                                })),
                        );
                    } else {
                        body = body.child(btn("qr-wait-link", "Open link in browser", p).on_click(
                            cx.listener(move |_, _, _, cx| {
                                cx.emit(QrEvent::OpenUrl(url.clone()));
                            }),
                        ));
                    }
                }
            }
            CaptchaPhase::Error(e) => {
                let parsed = parse_html_notice(&e);
                let text = if parsed.text.is_empty() {
                    e
                } else {
                    parsed.text
                };
                let mut actions = div().flex().flex_row().items_center().gap(px(6.0));
                if let Some(url) = parsed.link
                    && self
                        .web_origins()
                        .is_some_and(|(_, sys)| is_same_origin(&url, &sys))
                {
                    actions = actions.child(
                        btn("qr-err-verify", "Verify email in Phoenix", p)
                            .border_color(p.border_highlight.to_gpui())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_signin(&url, cx);
                            })),
                    );
                }
                actions = actions.child(open_browser("qr-captcha-browser", cx, self));
                body = body
                    .child(div().text_color(p.text_error.to_gpui()).child(text))
                    .child(actions);
            }
            CaptchaPhase::Expired => {
                body = body.child(
                    div()
                        .text_color(p.text_error.to_gpui())
                        .child("Captcha expired"),
                );
            }
            CaptchaPhase::NotRequired { pass } => {
                body = body.child(ok(if pass {
                    "✓ 4chan Pass: no captcha needed"
                } else {
                    "✓ Verification not required"
                }));
            }
            CaptchaPhase::Tasks {
                tasks,
                index,
                slider,
                ..
            } => {
                if index >= tasks.len() {
                    body = body.child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(6.0))
                            .items_center()
                            .child(ok(&format!(
                                "✓ Done ({0}/{0}) — ready to post",
                                tasks.len()
                            )))
                            .child(btn("qr-captcha-redo", "Redo", p).on_click(cx.listener(
                                |this, _, _, cx| this.captcha_input(CaptchaInput::RedoTasks, cx),
                            ))),
                    );
                } else {
                    let task = &tasks[index];
                    let prompt_pics: Vec<&Pic> = self
                        .captcha_pics
                        .prompts
                        .get(index)
                        .map(|v| v.iter().flatten().collect())
                        .unwrap_or_default();
                    if task.prompt.is_some() || !prompt_pics.is_empty() {
                        let mut row = div().flex().flex_row().items_center().gap(px(8.0)).w_full();
                        if let Some(t) = task.prompt.clone() {
                            row = row.child(div().flex_1().min_w_0().child(t));
                        }
                        for pp in prompt_pics {
                            row = row.child(
                                div()
                                    .flex_none()
                                    .border_1()
                                    .border_color(p.border_input.to_gpui())
                                    .child(pic_fit(pp, 120.0)),
                            );
                        }
                        body = body.child(row);
                    }
                    let max_w = self.comment_size.0;
                    let total_items = task.items.len();
                    let max_idx = total_items.saturating_sub(1) as u32;
                    let stage: AnyElement = match self
                        .captcha_pics
                        .items
                        .get(index)
                        .and_then(|list| list.get(slider as usize))
                        .cloned()
                    {
                        Some(Some(item)) => div()
                            .id("qr-captcha-stage")
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(p.bg_input.to_gpui())
                            .border_1()
                            .border_color(p.border_select.to_gpui())
                            .on_scroll(cx.listener(Self::on_captcha_scroll))
                            .child(pic_fit(&item, (max_w - 2.0).max(1.0)))
                            .into_any_element(),
                        Some(None) => muted(format!(
                            "(image {}/{total_items} could not be decoded)",
                            slider + 1
                        ))
                        .into_any_element(),
                        None => muted("(no candidate images in captcha)".into()).into_any_element(),
                    };
                    let slider_w = (max_w - 156.0).clamp(80.0, TASK_SLIDER_W);
                    body = body.child(div().min_h(px(60.0)).child(stage)).child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(4.0))
                            .items_center()
                            .child(
                                btn("qr-captcha-prev", "◀", p)
                                    .when(slider == 0, |b| b.opacity(0.45))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.step_slider(-1, cx);
                                    })),
                            )
                            .child(self.render_slider(slider_w, cx))
                            .child(
                                btn("qr-captcha-next-img", "▶", p)
                                    .when(slider >= max_idx, |b| b.opacity(0.45))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.step_slider(1, cx);
                                    })),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.0))
                                    .text_color(p.text_muted.to_gpui())
                                    .child(if total_items > 0 {
                                        format!("{}/{total_items}", slider + 1)
                                    } else {
                                        String::new()
                                    }),
                            )
                            .child(
                                btn(
                                    "qr-captcha-next",
                                    format!("Next ({}/{})", index + 1, tasks.len()),
                                    p,
                                )
                                .border_color(p.border_highlight.to_gpui())
                                .when(total_items == 0, |b| b.opacity(0.5))
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.captcha_input(CaptchaInput::CommitTask, cx)
                                    },
                                )),
                            ),
                    );
                }
            }
            CaptchaPhase::Legacy {
                fg_width,
                bg_width,
                slider,
                ..
            } => {
                let offset = crate::captcha::background_offset(slider, fg_width, bg_width);
                let h = self
                    .captcha_pics
                    .fg
                    .as_ref()
                    .map(|f| f.h)
                    .or(self.captcha_pics.bg.as_ref().map(|b| b.h))
                    .unwrap_or(80) as f32;
                let mut frame = div()
                    .relative()
                    .w(px(fg_width as f32))
                    .h(px(h))
                    .overflow_hidden()
                    .bg(gpui::white())
                    .border_1()
                    .border_color(p.border_input.to_gpui());
                if let Some(bg) = self.captcha_pics.bg.as_ref() {
                    frame = frame.child(pic(bg).absolute().top_0().left(px(offset as f32)));
                }
                if let Some(fg) = self.captcha_pics.fg.as_ref() {
                    frame = frame.child(pic(fg).absolute().top_0().left_0());
                } else {
                    frame = frame.child(muted("(captcha image could not be decoded)".into()));
                }
                body = body.child(frame);
                if self.captcha.slider_max().is_some() {
                    body = body.child(self.render_slider(fg_width as f32, cx));
                }
                body = body.child(
                    field(&self.captcha_text, p)
                        .flex_none()
                        .w(px(fg_width as f32)),
                );
                let _ = window;
            }
        }
        body.into_any_element()
    }

    fn render_file(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        let spoilers = self.info().and_then(|i| i.spoilers) == Some(1);
        let mut controls = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .child(
                btn("qr-attach", "Attach File… (or drop / Ctrl+V)", p)
                    .on_click(cx.listener(|this, _, _, cx| this.pick_file(cx))),
            )
            .child(
                btn("qr-oekaki", "Draw", p)
                    .tooltip(tooltip("Draw an image, or edit the attached one", p))
                    .on_click(cx.listener(|this, _, _, cx| this.open_oekaki(cx))),
            );
        if spoilers {
            let on = self.spoiler;
            controls = controls.child(
                btn("qr-spoiler", if on { "☑ Spoiler" } else { "☐ Spoiler" }, p).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.spoiler = !this.spoiler;
                        cx.notify();
                    }),
                ),
            );
        }
        let mut col = div().flex().flex_col().gap(px(3.0)).child(controls);
        if let Some(a) = self.attachment.clone() {
            let max = a.max_bytes(self.info());
            let over = a.bytes.len() as u64 > max;
            let size_text = if over {
                format!(
                    "{} (exceeds {} max!)",
                    format_size(a.bytes.len() as u64),
                    format_size(max)
                )
            } else {
                format_size(a.bytes.len() as u64)
            };
            let thumb: AnyElement = match self.attachment_thumb.as_ref() {
                Some(t) => pic(t).into_any_element(),
                None => div()
                    .px(px(4.0))
                    .border_1()
                    .border_color(p.border_input.to_gpui())
                    .child(if a.is_video() { "VIDEO" } else { "FILE" })
                    .into_any_element(),
            };
            col = col.child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(4.0))
                    .items_center()
                    .child(thumb)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.0))
                            .child(field(&self.file_name, p).flex_none().w_full())
                            .child(
                                div()
                                    .text_color(if over {
                                        p.text_error.to_gpui()
                                    } else {
                                        p.text_muted.to_gpui()
                                    })
                                    .child(size_text),
                            ),
                    )
                    .child(
                        btn("qr-file-rand", "🎲", p)
                            .tooltip(tooltip("Randomize filename", p))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(a) = this.attachment.as_mut() {
                                    a.name = random_filename(
                                        &crate::qr_model::sanitize_upload_filename(
                                            &a.name, &a.mime,
                                        ),
                                    );
                                    let n = a.name.clone();
                                    this.file_name.update(cx, |i, cx| i.set_text(&n, cx));
                                }
                            })),
                    )
                    .child(
                        btn("qr-file-remove", "×", p)
                            .tooltip(tooltip("Remove file", p))
                            .on_click(cx.listener(|this, _, _, cx| this.clear_attachment(cx))),
                    ),
            );
        }
        col.into_any_element()
    }
}

impl Render for QuickReply {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.hwnd.is_none() {
            self.hwnd = crate::win_os::hwnd_from_window(window);
        }
        self.sync_web_view();
        let p = self.palette;
        let info = self.info().cloned();
        let forced_anon = info.as_ref().and_then(|i| i.forced_anon) == Some(1);
        let new_thread = self.target_thread.is_none();
        let (cw, ch) = self.comment_size;
        let collapsed =
            self.autohide && !self.hovered && !self.submitting && !self.web_overlay_active();

        let mut root = div()
            .id("quick-reply")
            .absolute()
            .flex()
            .flex_col()
            .w(px(cw + 12.0))
            .bg(p.bg_surface.to_gpui())
            .border_1()
            .border_color(if self.drop_hover {
                p.border_highlight.to_gpui()
            } else {
                p.border_strong.to_gpui()
            })
            .shadow_lg()
            .text_color(p.text_primary.to_gpui())
            .occlude()
            .on_hover(cx.listener(|this, h: &bool, _, cx| {
                this.hovered = *h;
                cx.notify();
            }))
            .on_drag_move(cx.listener(Self::on_move_drag))
            .on_drag_move(cx.listener(Self::on_resize_drag))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.end_drags(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.end_drags(cx)),
            )
            .capture_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                let m = e.keystroke.modifiers;
                if (m.control || m.platform)
                    && !m.shift
                    && !m.alt
                    && e.keystroke.key == "v"
                    && this.paste_image(cx)
                {
                    cx.stop_propagation();
                }
            }))
            .drag_over::<ExternalPaths>(|s, _, _, _| s)
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.drop_hover = false;
                if let Some(path) = paths.paths().first().cloned() {
                    this.load_path(path, cx);
                }
            }));
        root = match self.pos {
            Some(pt) => root.left(pt.x).top(pt.y),
            None => root.right(px(18.0)).bottom(px(18.0)),
        };
        root = root.child(self.render_header(cx));
        if collapsed {
            return root;
        }

        let mut body = div().flex().flex_col().gap(px(4.0)).p(px(5.0));
        // Name + options (sage).
        let sage = is_sage(self.email.read(cx).text());
        let mut top = div().flex().flex_row().gap(px(4.0));
        if !forced_anon {
            top = top.child(field(&self.name, p));
        }
        top = top.child(field(&self.email, p)).child(
            btn("qr-sage", "sage", p)
                .when(sage, |b| b.border_color(p.border_highlight.to_gpui()))
                .tooltip(tooltip("Toggle sage (Alt+S)", p))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_sage(cx))),
        );
        body = body.child(top);
        if new_thread && !forced_anon {
            let required = info.as_ref().and_then(|i| i.require_subject) == Some(1);
            body = body.child(div().flex().flex_row().child(field(&self.subject, p)).when(
                required,
                |d| {
                    d.child(
                        div()
                            .px(px(4.0))
                            .text_color(p.text_muted.to_gpui())
                            .child("(required)"),
                    )
                },
            ));
        }
        if let Some(personas) = self.render_personas(cx) {
            body = body.child(personas);
        }
        // Board flags.
        if let Some(flags) = info.as_ref().and_then(|i| i.board_flags.clone())
            && !flags.is_empty()
        {
            let mut codes: Vec<String> = flags.keys().cloned().collect();
            codes.sort();
            let none_label = if info.as_ref().and_then(|i| i.country_flags) == Some(1) {
                "Geographic Location"
            } else {
                "None (No Flag)"
            };
            let label = match self.flag.as_ref() {
                Some(c) => flags.get(c).cloned().unwrap_or_else(|| c.clone()),
                None => none_label.to_owned(),
            };
            body = body.child(
                btn("qr-flag", format!("Flag: {label} ▾"), p).on_click(cx.listener(
                    move |this, _, _, cx| {
                        let i = this
                            .flag
                            .as_ref()
                            .and_then(|f| codes.iter().position(|c| c == f));
                        this.flag = match i {
                            None => codes.first().cloned(),
                            Some(i) if i + 1 < codes.len() => Some(codes[i + 1].clone()),
                            Some(_) => None,
                        };
                        cx.notify();
                    },
                )),
            );
        }
        // Comment + counter + resize grip.
        let cc = char_count(self.comment.read(cx).text(), info.as_ref());
        body = body.child(
            div()
                .relative()
                .w(px(cw))
                .h(px(ch))
                .bg(p.bg_input.to_gpui())
                .border_1()
                .border_color(p.border_input.to_gpui())
                .child(self.comment.clone())
                .child(
                    div()
                        .absolute()
                        .bottom(px(1.0))
                        .right(px(12.0))
                        .text_size(px(10.0))
                        .text_color(if cc.over {
                            p.text_error.to_gpui()
                        } else if cc.warn {
                            p.text_subject.to_gpui()
                        } else {
                            p.text_muted.to_gpui()
                        })
                        .child(format!("{} / {}", cc.count, cc.limit)),
                )
                .child(
                    div()
                        .id("qr-resize")
                        .absolute()
                        .bottom_0()
                        .right_0()
                        .size(px(10.0))
                        .cursor(gpui::CursorStyle::ResizeUpLeftDownRight)
                        .text_size(px(8.0))
                        .text_color(p.text_muted.to_gpui())
                        .child("◢")
                        .on_drag(ResizeDrag, |_, _, _, cx| cx.new(|_| NoPreview)),
                ),
        );
        if info.as_ref().and_then(|i| i.text_only) != Some(1) {
            body = body.child(self.render_file(cx));
        }
        body = body.child(self.render_captcha(window, cx));
        // Error / notice.
        if let Some(err) = self.error.clone() {
            let mut banner = div()
                .flex()
                .flex_col()
                .gap(px(3.0))
                .px(px(4.0))
                .py(px(2.0))
                .border_1()
                .border_color(p.text_error.to_gpui())
                .text_color(p.text_error.to_gpui())
                .child(err.message().to_owned());
            if matches!(err, PostFailure::Blocked(_)) {
                let url = self.thread_url();
                banner = banner.child(btn("qr-err-browser", "Open thread in browser", p).on_click(
                    cx.listener(move |_, _, _, cx| cx.emit(QrEvent::OpenUrl(url.clone()))),
                ));
            }
            body = body.child(banner);
        } else if let Some(n) = self.notice.clone() {
            body = body.child(div().text_color(p.text_quote.to_gpui()).child(n));
        }
        // Footer: target note + Post.
        let cd = self.cooldown_left(cx);
        let label = if self.submitting {
            "Posting…".to_owned()
        } else if cd > 0 {
            format!("Wait {cd}s")
        } else if new_thread {
            "Create Thread".to_owned()
        } else {
            "Post Reply".to_owned()
        };
        let note = self.target.label();
        body = body.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(10.0))
                        .text_color(match self.target {
                            PostTarget::Real => p.text_muted.to_gpui(),
                            _ => p.text_error.to_gpui(),
                        })
                        .child(note),
                )
                .child(
                    btn("qr-submit", label, p)
                        .border_color(p.border_highlight.to_gpui())
                        .tooltip(tooltip(
                            if cd > 0 {
                                format!("Per-board cooldown ({cd}s left). Shift+Click to force.")
                            } else {
                                "Submit post (Ctrl+Enter)".to_owned()
                            },
                            p,
                        ))
                        .on_click(cx.listener(|this, e: &gpui::ClickEvent, _, cx| {
                            this.submit(e.modifiers().shift, cx)
                        })),
                ),
        );
        root = root.child(body);
        if let Some((view, _)) = self.oekaki.as_ref() {
            root = root.child(
                div()
                    .absolute()
                    .bottom_0()
                    .right(px(cw + 20.0))
                    .child(view.clone()),
            );
        }
        root
    }
}

use gpui::prelude::FluentBuilder;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_size_parsing() {
        assert_eq!(parse_size("400px 200px"), Some((400.0, 200.0)));
        assert_eq!(
            parse_size("10px 10px"),
            Some((MIN_COMMENT_W, MIN_COMMENT_H))
        );
        assert_eq!(parse_size(""), None);
        assert_eq!(parse_size("abc"), None);
    }
}
