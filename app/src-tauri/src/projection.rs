use crate::{
    describe, operator,
    store::{Asset, Content, Item, Slide, Store},
    Outcome,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    sync::Mutex,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use uuid::Uuid;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Display {
    name: String,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    scale: f64,
}

impl From<tauri::Monitor> for Display {
    fn from(m: tauri::Monitor) -> Self {
        Self {
            name: m.name().cloned().unwrap_or_default(),
            x: m.position().x,
            y: m.position().y,
            width: m.size().width,
            height: m.size().height,
            scale: m.scale_factor(),
        }
    }
}

impl Display {
    #[cfg(not(target_os = "macos"))]
    fn overlaps(&self, other: &Self) -> bool {
        let (x, y, ox, oy) = (self.x as i64, self.y as i64, other.x as i64, other.y as i64);
        x < ox + other.width as i64
            && ox < x + self.width as i64
            && y < oy + other.height as i64
            && oy < y + self.height as i64
    }
}

#[cfg(target_os = "macos")]
fn extended_target(target: &Display, operator: &Display, topology: &[Display]) -> bool {
    use core_graphics::display::CGDisplay;

    // Tao reports each display's geometry at its own backing scale. Comparing
    // those rectangles can produce a false overlap on an extended desktop.
    target != operator
        && topology.len() >= 2
        && topology.iter().filter(|display| *display == target).count() == 1
        && CGDisplay::active_displays().is_ok_and(|ids| {
            ids.len() == topology.len()
                && ids.iter().all(|&id| !CGDisplay::new(id).is_in_mirror_set())
        })
}

#[cfg(not(target_os = "macos"))]
fn extended_target(target: &Display, operator: &Display, topology: &[Display]) -> bool {
    !target.overlaps(operator)
        && topology
            .iter()
            .filter(|display| display.overlaps(target))
            .count()
            == 1
}

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Extended,
    Shared,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Intent {
    Next,
    Previous,
    Jump { token: Uuid, index: usize },
    Black,
    Restore,
    ToggleBlack,
    Clear,
    Close,
    Take,
    NextItem,
    PreviousItem,
}

#[derive(Default)]
pub struct Session {
    generation: u64,
    revision: u64,
    output: Option<Output>,
    audio: Option<Audio>,
    message: String,
    shared_intent: Option<Intent>,
}

type Shared<'a> = State<'a, Mutex<Session>>;

struct Output {
    projectors: Vec<Projector>,
    topology: Vec<Display>,
    mode: Mode,
    suspended: bool,
    opening: Instant,
    video_stopped_at: u64,
    live: Option<Live>,
    pending: Option<Candidate>,
    black: bool,
}

struct Projector {
    label: String,
    display: Display,
    ready: bool,
    seen: u64,
    prepared: Option<Uuid>,
}

impl Output {
    fn ready(&self) -> bool {
        !self.suspended && self.projectors.iter().all(|projector| projector.ready)
    }

    fn candidate_ready(&self, candidate: &Candidate) -> bool {
        !matches!(&candidate.item.content, Content::Video { .. })
            || self
                .projectors
                .iter()
                .all(|projector| projector.prepared == Some(candidate.token))
    }

    fn audio_allowed(&self) -> bool {
        self.projectors
            .iter()
            .all(|projector| projector.seen >= self.video_stopped_at)
            && self.live.as_ref().and_then(Live::video).is_none()
    }

    fn apply(&mut self, intent: Intent) {
        match intent {
            Intent::Black => self.black = true,
            Intent::Restore if self.live.is_some() => self.black = false,
            Intent::ToggleBlack if self.live.is_some() => self.black = !self.black,
            Intent::Next | Intent::Previous => {
                if let Some(live) = &mut self.live {
                    if let Content::Slides { slides, .. } = &live.item.content {
                        live.index = if matches!(intent, Intent::Next) {
                            (live.index + 1).min(slides.len() - 1)
                        } else {
                            live.index.saturating_sub(1)
                        };
                    }
                }
            }
            Intent::Jump { token, index } => {
                if let Some(live) = self.live.as_mut().filter(|live| live.token == token) {
                    if matches!(&live.item.content, Content::Slides { slides, .. } if index < slides.len())
                    {
                        live.index = index;
                    }
                }
            }
            _ => {}
        }
    }
}

struct Live {
    item: Item,
    index: usize,
    token: Uuid,
}

struct Candidate {
    item: Item,
    token: Uuid,
    failed: bool,
}

#[derive(Clone, Serialize)]
struct Audio {
    item: Uuid,
    asset: Asset,
    token: Uuid,
}

#[derive(Clone, Serialize)]
struct Video {
    asset: Asset,
    token: Uuid,
}

impl Live {
    fn video(&self) -> Option<Video> {
        match &self.item.content {
            Content::Video { video } => Some(Video {
                asset: video.clone(),
                token: self.token,
            }),
            _ => None,
        }
    }

    fn slide(&self) -> Option<&Slide> {
        match &self.item.content {
            Content::Slides { slides, .. } => slides.get(self.index),
            _ => None,
        }
    }
}

impl Session {
    pub fn allow_update(&self) -> Outcome<()> {
        if self.output.is_some() {
            return Err("Close projection output before installing the update.".into());
        }
        Ok(())
    }

    fn commit_take(&mut self, token: Uuid, index: usize) -> Outcome<()> {
        let revision = self.revision + 1;
        let output = self
            .output
            .as_mut()
            .filter(|out| out.ready())
            .ok_or("Projection is unavailable.")?;
        let candidate = output
            .pending
            .as_ref()
            .filter(|candidate| {
                candidate.token == token && !candidate.failed && output.candidate_ready(candidate)
            })
            .ok_or("Prepared content is no longer ready.")?;
        if index != 0
            && !matches!(&candidate.item.content, Content::Slides { slides, .. } if index < slides.len())
        {
            return Err("The selected slide is unavailable.".into());
        }
        let candidate = output.pending.take().ok_or("No prepared item.")?;
        if output.live.as_ref().and_then(Live::video).is_some() {
            output.video_stopped_at = revision;
        }
        let had_live = output.live.is_some();
        let item = candidate.item;
        let audio = match &item.content {
            Content::Slides { audio, .. } => audio.as_ref(),
            Content::Audio { audio } => Some(audio),
            Content::Video { .. } => None,
        }
        .map(|asset| Audio {
            item: item.id,
            asset: asset.clone(),
            token,
        });
        output.black = false;
        output.live = Some(Live { item, index, token });
        let preserve_audio = !had_live
            && self
                .audio
                .as_ref()
                .zip(audio.as_ref())
                .is_some_and(|(current, next)| {
                    current.item == next.item && current.asset == next.asset
                });
        if !preserve_audio {
            self.audio = audio;
        }
        self.revision = revision;
        self.message.clear();
        Ok(())
    }

    pub fn allows_media(&self, label: &str, group: Uuid, id: Uuid) -> bool {
        let Some(output) = self.output.as_ref().filter(|output| {
            output.ready()
                && output
                    .projectors
                    .iter()
                    .any(|projector| projector.label == label)
        }) else {
            return false;
        };
        let matches = |asset: &Asset| asset.group == group && asset.id == id;
        if let Some(live) = &output.live {
            if matches!(live.slide(), Some(Slide::Image { asset, .. }) if matches(asset))
                || matches!(&live.item.content, Content::Video { video } if matches(video))
            {
                return true;
            }
        }
        matches!(&output.pending, Some(candidate)
            if matches!(&candidate.item.content, Content::Video { video } if matches(video)))
    }
}

fn monitors(window: &WebviewWindow) -> Outcome<Vec<Display>> {
    let mut list: Vec<_> = window
        .available_monitors()
        .map_err(describe)?
        .into_iter()
        .map(Display::from)
        .collect();
    list.sort_by(|a, b| {
        (a.x, a.y, &a.name, a.width, a.height)
            .cmp(&(b.x, b.y, &b.name, b.width, b.height))
            .then_with(|| a.scale.total_cmp(&b.scale))
    });
    Ok(list)
}

fn current(window: &WebviewWindow) -> Option<Display> {
    window.current_monitor().ok().flatten().map(Display::from)
}

fn placed(window: &WebviewWindow, target: &Display) -> bool {
    current(window).as_ref() == Some(target) && window.is_fullscreen().unwrap_or(false)
}

fn main_window(app: &AppHandle) -> Outcome<WebviewWindow> {
    app.get_webview_window("main")
        .ok_or_else(|| "Operator window closed.".into())
}

fn retire(app: &AppHandle, session: &mut Session, message: &str) {
    if let Some(output) = session.output.take() {
        for projector in output.projectors {
            if let Some(window) = app.get_webview_window(&projector.label) {
                let _ = window.hide();
                let _ = window.destroy();
            }
        }
        if output.mode == Mode::Shared {
            if let Ok(main) = main_window(app) {
                let _ = main.show();
                let _ = main.set_focus();
            }
        }
    }
    session.shared_intent = None;
    session.message = message.into();
    session.revision += 1;
}

fn check(app: &AppHandle, session: &mut Session) {
    let Some(output) = &mut session.output else {
        return;
    };
    let mut placement_ok = true;
    for projector in &output.projectors {
        let Some(window) = app.get_webview_window(&projector.label) else {
            retire(
                app,
                session,
                "Output closed. Confirm output and Take again.",
            );
            return;
        };
        if !output.suspended {
            placement_ok &= if projector.ready {
                placed(&window, &projector.display)
            } else {
                output.opening.elapsed() < Duration::from_secs(8)
            };
        }
    }
    if output.suspended {
        return;
    }
    if placement_ok
        && main_window(app).is_ok_and(|main| {
            monitors(&main).is_ok_and(|list| list == output.topology)
                && (output.mode == Mode::Shared
                    || current(&main).is_some_and(|operator| {
                        output.projectors.iter().all(|projector| {
                            extended_target(&projector.display, &operator, &output.topology)
                        })
                    }))
        })
    {
        return;
    }
    if output.mode == Mode::Shared && output.ready() {
        output.suspended = true;
        if output.live.as_ref().and_then(Live::video).is_some() {
            output.video_stopped_at = session.revision + 1;
        }
        output.live = None;
        output.pending = None;
        output.black = true;
        session.revision += 1;
        session.shared_intent = None;
        session.message = "Presentation suspended. Press Esc to return to Pelita.".into();
    } else {
        retire(
            app,
            session,
            "Projection suspended. Confirm output and Take again.",
        );
    }
}

#[derive(Serialize)]
pub struct DisplayList {
    displays: Vec<Display>,
    operator: Option<Display>,
    extended: Vec<usize>,
    preferred: Vec<usize>,
}

#[tauri::command]
pub async fn displays(window: WebviewWindow, store: State<'_, Store>) -> Outcome<DisplayList> {
    operator(&window)?;
    let displays = monitors(&window)?;
    let operator = current(&window);
    let extended: Vec<_> = displays
        .iter()
        .enumerate()
        .filter(|(_, display)| {
            operator
                .as_ref()
                .is_some_and(|operator| extended_target(display, operator, &displays))
        })
        .map(|(index, _)| index)
        .collect();
    let saved: Vec<Display> = fs::read(store.root.join("preferred-display.json"))
        .ok()
        .and_then(|bytes| {
            serde_json::from_slice(&bytes)
                .or_else(|_| serde_json::from_slice::<Display>(&bytes).map(|display| vec![display]))
                .ok()
        })
        .unwrap_or_default();
    let preferred = saved
        .iter()
        .map(|saved| {
            if !unique_name(saved, &displays) {
                return None;
            }
            extended
                .iter()
                .copied()
                .find(|&index| &displays[index] == saved)
        })
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default();
    Ok(DisplayList {
        displays,
        operator,
        extended,
        preferred,
    })
}

#[tauri::command]
pub async fn confirm(
    window: WebviewWindow,
    app: AppHandle,
    state: Shared<'_>,
    store: State<'_, Store>,
    topology: Vec<Display>,
    mut indices: Vec<usize>,
    mode: Mode,
) -> Outcome<()> {
    operator(&window)?;
    let _write = store.allow_write()?;
    let mut session = state.lock().map_err(describe)?;
    let actual = monitors(&window)?;
    if actual != topology {
        return Err("Displays changed. Refresh before confirming.".into());
    }
    let operator_display = current(&window).ok_or("Operator display unavailable.")?;
    let targets = if mode == Mode::Extended {
        indices.sort_unstable();
        if indices.is_empty() || indices.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err("Select one or more distinct projector displays.".into());
        }
        indices
            .into_iter()
            .map(|index| {
                actual
                    .get(index)
                    .filter(|target| extended_target(target, &operator_display, &actual))
                    .cloned()
                    .ok_or("Choose verified extended displays separate from the operator window.")
            })
            .collect::<Result<Vec<_>, _>>()?
    } else {
        vec![operator_display]
    };

    retire(&app, &mut session, "Opening black output…");
    session.generation += 1;
    let output = Output {
        projectors: targets
            .into_iter()
            .enumerate()
            .map(|(index, display)| Projector {
                label: format!("projector-{}-{index}", session.generation),
                display,
                ready: false,
                seen: 0,
                prepared: None,
            })
            .collect(),
        topology: actual,
        mode,
        suspended: false,
        opening: Instant::now(),
        video_stopped_at: 0,
        live: None,
        pending: None,
        black: true,
    };

    let opened = output.projectors.iter().try_for_each(|target| {
        let builder = WebviewWindowBuilder::new(
            &app,
            &target.label,
            WebviewUrl::App("projector.html".into()),
        )
        .title("Pelita Output")
        .visible(false)
        .decorations(false)
        .focused(mode == Mode::Shared)
        .skip_taskbar(true)
        .background_color(tauri::webview::Color(0, 0, 0, 255));
        let target = &target.display;
        #[cfg(target_os = "macos")]
        let builder = builder
            .position(
                f64::from(target.x) / target.scale + 32.0,
                f64::from(target.y) / target.scale + 32.0,
            )
            .inner_size(320.0, 240.0);
        let projector = builder.build().map_err(describe)?;
        #[cfg(not(target_os = "macos"))]
        projector
            .set_position(tauri::PhysicalPosition::new(target.x, target.y))
            .map_err(describe)?;
        if mode == Mode::Shared {
            window.hide().map_err(describe)?;
        }
        projector.set_fullscreen(true).map_err(describe)?;
        projector.show().map_err(describe)?;
        if mode == Mode::Shared {
            projector.set_focus().map_err(describe)?;
            projector.as_ref().set_focus().map_err(describe)?;
        }
        Ok(())
    });
    session.output = Some(output);
    if opened.is_err() {
        retire(&app, &mut session, "Could not open projection.");
    }
    opened
}

fn unique_name(target: &Display, topology: &[Display]) -> bool {
    !target.name.is_empty()
        && topology
            .iter()
            .filter(|display| display.name == target.name)
            .count()
            == 1
}

fn remember_displays(store: &Store, output: &Output) {
    let targets: Vec<_> = output
        .projectors
        .iter()
        .map(|projector| &projector.display)
        .collect();
    if !targets
        .iter()
        .all(|target| unique_name(target, &output.topology))
    {
        return;
    }
    if let Ok(bytes) = serde_json::to_vec(&targets) {
        let path = store.root.join("preferred-display.tmp");
        if fs::write(&path, bytes).is_ok() {
            let _ = fs::rename(path, store.root.join("preferred-display.json"));
        }
    }
}

#[derive(Serialize)]
pub struct Frame {
    revision: u64,
    black: bool,
    slide: Option<Slide>,
    video: Option<Video>,
    candidate: Option<Video>,
    shared: bool,
    muted: bool,
}

#[derive(Deserialize)]
pub struct Feedback {
    seen: u64,
    ready: Option<Uuid>,
    failed: Option<Uuid>,
}

#[tauri::command]
pub async fn projector(
    window: WebviewWindow,
    app: AppHandle,
    state: Shared<'_>,
    store: State<'_, Store>,
    feedback: Feedback,
) -> Outcome<Option<Frame>> {
    let mut guard = state.lock().map_err(describe)?;
    let session = &mut *guard;
    check(&app, session);
    let revision = session.revision;
    let Some(output) = session.output.as_mut() else {
        return Ok(None);
    };
    let Some((index, projector)) = output
        .projectors
        .iter_mut()
        .enumerate()
        .find(|(_, projector)| projector.label == window.label())
    else {
        return Ok(None);
    };
    let newly_ready = !projector.ready && !output.suspended && placed(&window, &projector.display);
    if newly_ready {
        projector.ready = true;
    }
    projector.seen = projector.seen.max(feedback.seen.min(revision));
    if let Some(candidate) = &mut output.pending {
        if feedback.ready == Some(candidate.token) {
            projector.prepared = feedback.ready;
        }
        candidate.failed |= feedback.failed == Some(candidate.token);
    }
    if output
        .live
        .as_ref()
        .and_then(Live::video)
        .is_some_and(|video| feedback.failed == Some(video.token))
    {
        output.live = None;
        output.black = true;
        output.video_stopped_at = revision + 1;
        session.revision += 1;
        session.message = "Video playback failed. Take another item or retry.".into();
    } else if newly_ready && output.ready() {
        if output.mode == Mode::Extended {
            remember_displays(&store, output);
        }
        session.message = "Output confirmed. Ready to Take.".into();
    }
    Ok(Some(Frame {
        revision: session.revision,
        black: output.black,
        slide: output.live.as_ref().and_then(Live::slide).cloned(),
        video: output.live.as_ref().and_then(Live::video),
        candidate: output
            .pending
            .as_ref()
            .and_then(|candidate| match &candidate.item.content {
                Content::Video { video } => Some(Video {
                    asset: video.clone(),
                    token: candidate.token,
                }),
                _ => None,
            }),
        shared: output.mode == Mode::Shared,
        muted: index != 0,
    }))
}

#[derive(Serialize)]
pub struct LiveStatus {
    id: Uuid,
    token: Uuid,
    title: String,
    kind: &'static str,
    index: usize,
    count: usize,
    slide: Option<Slide>,
}

#[derive(Serialize)]
pub struct Status {
    revision: u64,
    message: String,
    ready: bool,
    opening: bool,
    active: bool,
    shared: bool,
    shared_intent: Option<&'static str>,
    black: bool,
    live: Option<LiveStatus>,
    audio: Option<Audio>,
    audio_allowed: bool,
    candidate: Option<(Uuid, bool, bool)>,
}

#[tauri::command]
pub async fn status(window: WebviewWindow, app: AppHandle, state: Shared<'_>) -> Outcome<Status> {
    operator(&window)?;
    let mut session = state.lock().map_err(describe)?;
    check(&app, &mut session);
    let intent = session.shared_intent.take().map(|intent| match intent {
        Intent::NextItem => "next_item",
        Intent::PreviousItem => "previous_item",
        _ => "take",
    });
    let output = session.output.as_ref();
    let live = output.and_then(|output| output.live.as_ref()).map(|live| {
        let (kind, count) = match &live.item.content {
            Content::Slides { slides, .. } => ("slides", slides.len()),
            Content::Video { .. } => ("video", 0),
            Content::Audio { .. } => ("audio", 0),
        };
        LiveStatus {
            id: live.item.id,
            token: live.token,
            title: live.item.title.clone(),
            kind,
            index: live.index,
            count,
            slide: live.slide().cloned(),
        }
    });
    Ok(Status {
        revision: session.revision,
        message: session.message.clone(),
        ready: output.is_some_and(Output::ready),
        opening: output.is_some_and(|output| !output.ready() && !output.suspended),
        active: output.is_some(),
        shared: output.is_some_and(|output| output.mode == Mode::Shared),
        shared_intent: intent,
        black: output.is_none_or(|output| output.black),
        live,
        audio: session.audio.clone(),
        audio_allowed: output.is_none_or(Output::audio_allowed),
        candidate: output.and_then(|output| {
            output.pending.as_ref().map(|candidate| {
                (
                    candidate.token,
                    output.candidate_ready(candidate),
                    candidate.failed,
                )
            })
        }),
    })
}

#[tauri::command]
pub async fn prepare_take(
    window: WebviewWindow,
    app: AppHandle,
    state: Shared<'_>,
    store: State<'_, Store>,
    id: Uuid,
) -> Outcome<Uuid> {
    operator(&window)?;
    let item = store.library.lock().map_err(describe)?.item(id)?;
    crate::packs::check_take(&*store.database.lock().map_err(describe)?, &item)?;
    for asset in item.assets() {
        store
            .asset(asset)
            .map_err(|_| format!("{} is unavailable. Relink or skip this item.", asset.name))?;
    }
    let mut session = state.lock().map_err(describe)?;
    check(&app, &mut session);
    let output = session
        .output
        .as_mut()
        .filter(|out| out.ready())
        .ok_or("Confirm projection output first.")?;
    let token = Uuid::new_v4();
    output.pending = Some(Candidate {
        item,
        token,
        failed: false,
    });
    Ok(token)
}

#[tauri::command]
pub async fn cancel_take(window: WebviewWindow, state: Shared<'_>, token: Uuid) -> Outcome<()> {
    operator(&window)?;
    let mut session = state.lock().map_err(describe)?;
    if let Some(output) = &mut session.output {
        if output
            .pending
            .as_ref()
            .is_some_and(|candidate| candidate.token == token)
        {
            output.pending = None;
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn take(
    window: WebviewWindow,
    app: AppHandle,
    state: Shared<'_>,
    store: State<'_, Store>,
    token: Uuid,
    index: usize,
) -> Outcome<u64> {
    operator(&window)?;
    let mut session = state.lock().map_err(describe)?;
    check(&app, &mut session);
    let database = store.database.lock().map_err(describe)?;
    if let Some(candidate) = session
        .output
        .as_ref()
        .and_then(|out| out.pending.as_ref())
        .filter(|candidate| candidate.token == token)
    {
        crate::packs::check_take(&database, &candidate.item)?;
    }
    session.commit_take(token, index)?;
    Ok(session.revision)
}

#[tauri::command]
pub async fn action(
    window: WebviewWindow,
    app: AppHandle,
    state: Shared<'_>,
    intent: Intent,
) -> Outcome<()> {
    let mut session = state.lock().map_err(describe)?;
    check(&app, &mut session);
    let operator = window.label() == "main";
    let shared = session
        .output
        .as_ref()
        .is_some_and(|out| out.mode == Mode::Shared && out.projectors[0].label == window.label());
    if !operator && !shared {
        return Err("Output controls unavailable.".into());
    }
    if matches!(intent, Intent::Close) {
        retire(
            &app,
            &mut session,
            "Output closed. Confirm output to project.",
        );
        return Ok(());
    }
    if matches!(intent, Intent::Clear) {
        session.shared_intent = None;
        let revision = session.revision + 1;
        if let Some(output) = &mut session.output {
            if output.live.as_ref().and_then(Live::video).is_some() {
                output.video_stopped_at = revision;
            }
            output.live = None;
            output.pending = None;
            output.black = true;
        }
        session.audio = None;
        session.revision += 1;
        return Ok(());
    }
    let output = session
        .output
        .as_mut()
        .filter(|out| out.ready())
        .ok_or("Confirm projection output first.")?;
    match intent {
        Intent::Take | Intent::NextItem | Intent::PreviousItem if shared => {
            session.shared_intent = Some(intent);
            return Ok(());
        }
        Intent::Next | Intent::Previous | Intent::Black | Intent::Restore | Intent::ToggleBlack => {
            output.apply(intent)
        }
        Intent::Jump { .. } if operator => output.apply(intent),
        _ => return Ok(()),
    }
    session.revision += 1;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Kind;

    fn session() -> Session {
        let display = Display {
            name: "Test projector".into(),
            x: 100,
            y: 100,
            width: 1920,
            height: 1080,
            scale: 1.0,
        };
        Session {
            output: Some(Output {
                topology: vec![display.clone()],
                projectors: vec![Projector {
                    label: "projector-1".into(),
                    display,
                    ready: true,
                    seen: 0,
                    prepared: None,
                }],
                mode: Mode::Extended,
                suspended: false,
                opening: Instant::now(),
                video_stopped_at: 0,
                live: None,
                pending: None,
                black: true,
            }),
            ..Session::default()
        }
    }

    fn asset(kind: Kind) -> Asset {
        Asset {
            group: Uuid::new_v4(),
            id: Uuid::new_v4(),
            kind,
            name: format!("fixture.{}", kind.extension()),
            size: 1024,
        }
    }

    fn stage(session: &mut Session, item: Item) -> Uuid {
        let token = Uuid::new_v4();
        session.output.as_mut().unwrap().pending = Some(Candidate {
            item,
            token,
            failed: false,
        });
        token
    }

    #[test]
    fn update_requires_closed_output_even_when_black() {
        let mut session = session();
        session.output.as_mut().unwrap().black = true;
        assert!(session.allow_update().is_err());
        session.output = None;
        assert!(session.allow_update().is_ok());
    }

    #[test]
    fn navigation_and_mask_preserve_transport_and_clamp() {
        let mut session = session();
        let item = Item {
            song: None,
            id: Uuid::new_v4(),
            title: "Hymn".into(),
            content: Content::Slides {
                presentation: None,
                slides: vec![
                    Slide::Text {
                        text: "First".into(),
                    },
                    Slide::Text {
                        text: "Last".into(),
                    },
                ],
                audio: Some(asset(Kind::Mp3)),
            },
        };
        let token = stage(&mut session, item.clone());
        session.commit_take(token, 0).unwrap();
        let output = session.output.as_mut().unwrap();
        output.apply(Intent::Previous);
        assert_eq!(output.live.as_ref().unwrap().index, 0);
        output.apply(Intent::Black);
        output.apply(Intent::Next);
        output.apply(Intent::Next);
        assert_eq!(output.live.as_ref().unwrap().index, 1);
        assert!(output.black);
        output.apply(Intent::Restore);
        assert!(!output.black);
        assert_eq!(session.audio.as_ref().unwrap().token, token);

        output.live = None;
        let recovery = stage(&mut session, item);
        session.commit_take(recovery, 0).unwrap();
        assert_eq!(session.audio.unwrap().token, token);
    }

    #[test]
    fn take_and_jump_validate_slide_index_and_live_token() {
        let mut session = session();
        let last = asset(Kind::Png);
        let first = Asset {
            group: last.group,
            ..asset(Kind::Png)
        };
        let thumb = Asset {
            group: last.group,
            ..asset(Kind::Webp)
        };
        let presentation = serde_json::from_value(serde_json::json!({
            "id": last.group, "format": "pptx", "provider": "libreoffice", "warnings": []
        }))
        .unwrap();
        let item = Item {
            song: None,
            id: Uuid::new_v4(),
            title: "Imported PowerPoint".into(),
            content: Content::Slides {
                presentation: Some(presentation),
                slides: vec![
                    Slide::Image {
                        asset: first.clone(),
                        thumbnail: Some(Asset {
                            group: last.group,
                            ..asset(Kind::Webp)
                        }),
                    },
                    Slide::Image {
                        thumbnail: Some(thumb.clone()),
                        asset: last.clone(),
                    },
                ],
                audio: Some(asset(Kind::Mp3)),
            },
        };
        let token = stage(&mut session, item);
        assert!(session.commit_take(token, 2).is_err());
        session.commit_take(token, 1).unwrap();
        assert!(session.allows_media("projector-1", last.group, last.id));
        assert!(!session.allows_media("projector-1", thumb.group, thumb.id));
        assert!(!session.allows_media("projector-1", first.group, first.id));

        let output = session.output.as_mut().unwrap();
        output.apply(Intent::Black);
        output.apply(Intent::Jump { token, index: 2 });
        output.apply(Intent::Jump {
            token: Uuid::new_v4(),
            index: 0,
        });
        assert_eq!(output.live.as_ref().unwrap().index, 1);
        let jump =
            serde_json::from_value(serde_json::json!({ "jump": { "token": token, "index": 0 } }))
                .unwrap();
        output.apply(jump);
        assert_eq!(output.live.as_ref().unwrap().index, 0);
        assert!(output.black);
        assert!(!session.allows_media("projector-1", last.group, last.id));
        assert!(session.allows_media("projector-1", first.group, first.id));
        assert_eq!(session.audio.unwrap().token, token);
    }

    #[test]
    fn video_requires_every_projector_and_stops_audio_on_commit() {
        let mut session = session();
        let music = Item {
            song: None,
            id: Uuid::new_v4(),
            title: "Music".into(),
            content: Content::Audio {
                audio: asset(Kind::Mp3),
            },
        };
        let music_token = stage(&mut session, music.clone());
        let output = session.output.as_mut().unwrap();
        output.projectors.push(Projector {
            label: "projector-2".into(),
            display: Display {
                x: 2020,
                ..output.projectors[0].display.clone()
            },
            ready: false,
            seen: 0,
            prepared: None,
        });
        assert!(session.commit_take(music_token, 0).is_err());
        session.output.as_mut().unwrap().projectors[1].ready = true;
        session.commit_take(music_token, 0).unwrap();

        let video = asset(Kind::Mp4);
        let item = Item {
            song: None,
            id: Uuid::new_v4(),
            title: "Video".into(),
            content: Content::Video {
                video: video.clone(),
            },
        };
        let token = stage(&mut session, item.clone());
        assert!(session.allows_media("projector-1", video.group, video.id));
        assert!(session.allows_media("projector-2", video.group, video.id));
        assert!(!session.allows_media("projector-0", video.group, video.id));
        assert!(session.commit_take(token, 0).is_err());
        assert_eq!(session.audio.as_ref().unwrap().token, music_token);
        session.output.as_mut().unwrap().projectors[0].prepared = Some(token);
        session.output.as_mut().unwrap().projectors[1].prepared = Some(music_token);
        assert!(session.commit_take(token, 0).is_err());
        let output = session.output.as_mut().unwrap();
        output.projectors[1].prepared = Some(token);
        output.pending.as_mut().unwrap().failed = true;
        assert!(session.commit_take(token, 0).is_err());
        assert_eq!(session.audio.as_ref().unwrap().token, music_token);
        let retry = stage(&mut session, item);
        assert!(session.commit_take(retry, 0).is_err());
        for projector in &mut session.output.as_mut().unwrap().projectors {
            projector.prepared = Some(retry);
        }
        assert!(session.commit_take(token, 0).is_err());
        session.commit_take(retry, 0).unwrap();
        assert!(session.audio.is_none());

        let recovery = stage(&mut session, music);
        session.commit_take(recovery, 0).unwrap();
        let output = session.output.as_mut().unwrap();
        assert_eq!(output.video_stopped_at, session.revision);
        output.projectors[0].seen = session.revision;
        assert!(!output.audio_allowed());
        output.projectors[1].seen = session.revision;
        assert!(output.audio_allowed());
    }
}
