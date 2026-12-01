//! The render stage of the pipeline, behind one small type.
//!
//! The renderer is built once per bench run, outside every timed region, and draws a few
//! frames before anything is measured: a GPU renderer creates its device and compiles its
//! pipelines on construction and on the first frames.
//!
//! A frame is drawn offscreen in two steps. [`RenderStage::submit`] is the part the thread
//! handling input pays for, and the part inside the keystroke-to-submit number: building the
//! scene and handing vello's GPU work to the GPU. [`RenderStage::finish`] then waits for the GPU
//! to complete the frame and reads its pixels back into memory. Both of those are timed, and
//! neither is in the headline: the input loop does not block on the GPU, and the windowed path
//! has no readback at all.
//!
//! If the renderer cannot be built, or fails or panics while rendering, the stage becomes
//! unavailable with a reason and the bench carries on timing dispatch and pump.

use std::any::Any;
use std::hint::black_box;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};

use edom_core::Editor;
use petra::{Frame, Renderer};

/// How the timed part of the render stage is named in every report.
pub const RENDER_LABEL: &str = "render CPU (scene build + GPU submission)";

/// Frames drawn right after construction, before any measurement.
pub const WARMUP_FRAMES: usize = 8;

/// The parts of one frame. The first two come from the renderer's own clocks and make up the
/// timed render stage; the last two happen after the headline region has ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RenderBreakdown {
    /// CPU: laying out the visible text and encoding the scene.
    pub scene_build_ns: Option<u64>,
    /// CPU: vello resolving the scene and submitting its GPU work.
    pub gpu_submit_ns: Option<u64>,
    /// Waiting, after submission, for the GPU to finish the frame. Not in the headline.
    pub gpu_wait_ns: Option<u64>,
    /// Copying the finished frame's pixels into memory. A bench artefact: the windowed path
    /// presents the surface instead. Not in the headline.
    pub readback_ns: Option<u64>,
}

impl RenderBreakdown {
    pub const NOT_REPORTED: RenderBreakdown = RenderBreakdown {
        scene_build_ns: None,
        gpu_submit_ns: None,
        gpu_wait_ns: None,
        readback_ns: None,
    };
}

fn ns(duration: Duration) -> Option<u64> {
    Some(u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX))
}

/// The call into the renderer that the headline times: scene build and GPU submission, with no
/// wait. The caller times the whole call; the breakdown comes from the renderer's own clocks.
fn submit_once(
    renderer: &mut Renderer,
    editor: &Editor,
    (width, height): (u32, u32),
) -> Result<RenderBreakdown, String> {
    let timings = renderer
        .submit_offscreen(editor, width, height)
        .map_err(|e| e.to_string())?;
    Ok(RenderBreakdown {
        scene_build_ns: ns(timings.scene),
        gpu_submit_ns: ns(timings.submit),
        gpu_wait_ns: None,
        readback_ns: None,
    })
}

/// Wait for the GPU to finish the submitted frame, then read it back into `frame`. Returns the
/// time each took. The wait starts when this is called, which is right after the submission.
fn finish_once(renderer: &mut Renderer, frame: &mut Frame) -> Result<(Duration, Duration), String> {
    let start = Instant::now();
    renderer.wait_for_gpu().map_err(|e| e.to_string())?;
    let wait = start.elapsed();
    let readback = renderer.read_back(frame).map_err(|e| e.to_string())?;
    black_box(&frame.pixels);
    Ok((wait, readback))
}

fn panic_text(payload: Box<dyn Any + Send>) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_owned()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "panic with a non-string payload".to_owned()
    }
}

/// Run one renderer call, turning a panic into an error like any other.
fn contained<T>(call: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    match catch_unwind(AssertUnwindSafe(call)) {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(reason)) => Err(format!("the renderer failed: {reason}")),
        Err(payload) => Err(format!("the renderer panicked: {}", panic_text(payload))),
    }
}

enum State {
    Ready {
        renderer: Box<Renderer>,
        frame: Frame,
    },
    /// Counts as rendering but draws nothing; see [`RenderStage::null`].
    Null,
    Unavailable(String),
}

pub struct RenderStage {
    state: State,
    size: (u32, u32),
    construction: Duration,
    warmup_frames: usize,
}

/// What the report says about the renderer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RendererInfo {
    /// Time to build the renderer and draw the warm-up frames. Not part of any sample.
    pub construction: Duration,
    pub warmup_frames: usize,
    /// Why the render stage is unavailable, if it is.
    pub unavailable: Option<String>,
}

impl RenderStage {
    /// Build the renderer and draw [`WARMUP_FRAMES`] frames. Never fails: a renderer that
    /// cannot be built leaves the stage unavailable.
    pub fn new(width: u32, height: u32) -> RenderStage {
        let started = Instant::now();
        // A renderer that cannot be built (no usable GPU adapter) is an error value. Panics are
        // caught as well: at the edge of a measurement tool the bench should still report
        // dispatch and pump whatever the graphics stack does.
        let built = catch_unwind(|| -> Result<(Box<Renderer>, Frame), String> {
            let mut renderer = Box::new(Renderer::try_new().map_err(|e| e.to_string())?);
            let mut frame = Frame::new(width, height);
            let editor = Editor::new();
            for _ in 0..WARMUP_FRAMES {
                submit_once(&mut renderer, &editor, (width, height))?;
                finish_once(&mut renderer, &mut frame)?;
            }
            Ok((renderer, frame))
        })
        .unwrap_or_else(|payload| Err(panic_text(payload)));
        let (state, warmup_frames) = match built {
            Ok((renderer, frame)) => (State::Ready { renderer, frame }, WARMUP_FRAMES),
            Err(reason) => (
                State::Unavailable(format!("the renderer could not be set up: {reason}")),
                0,
            ),
        };
        RenderStage {
            state,
            size: (width, height),
            construction: started.elapsed(),
            warmup_frames,
        }
    }

    /// A stage that reports a render of no work with no breakdown. It lets tests of the runner
    /// and the reports run without a GPU and without timing noise. Never used for a real run.
    pub fn null(width: u32, height: u32) -> RenderStage {
        RenderStage {
            state: State::Null,
            size: (width, height),
            construction: Duration::ZERO,
            warmup_frames: 0,
        }
    }

    /// A stage that never renders, for tests and for reporting dispatch and pump alone.
    pub fn unavailable(reason: impl Into<String>) -> RenderStage {
        RenderStage {
            state: State::Unavailable(reason.into()),
            size: (0, 0),
            construction: Duration::ZERO,
            warmup_frames: 0,
        }
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// Whether this is the [`RenderStage::null`] stage, which draws nothing.
    pub fn is_null(&self) -> bool {
        matches!(self.state, State::Null)
    }

    pub fn is_available(&self) -> bool {
        !matches!(self.state, State::Unavailable(_))
    }

    pub fn unavailable_reason(&self) -> Option<&str> {
        match &self.state {
            State::Ready { .. } | State::Null => None,
            State::Unavailable(reason) => Some(reason),
        }
    }

    pub fn info(&self) -> RendererInfo {
        RendererInfo {
            construction: self.construction,
            warmup_frames: self.warmup_frames,
            unavailable: self.unavailable_reason().map(str::to_owned),
        }
    }

    /// Build the scene for `editor` and submit its GPU work, without waiting for the GPU. The
    /// breakdown has the two CPU parts; [`RenderStage::finish`] adds the rest. `None` when the
    /// stage is unavailable, including when this very call failed or panicked; the renderer is
    /// not used again after that.
    ///
    /// This runs inside the timed region. On the normal path it adds nothing to the renderer's
    /// own work: `catch_unwind` costs nothing unless a panic unwinds.
    #[inline]
    pub fn submit(&mut self, editor: &Editor) -> Option<RenderBreakdown> {
        let size = self.size;
        let renderer = match &mut self.state {
            State::Ready { renderer, .. } => renderer,
            State::Null => return Some(RenderBreakdown::NOT_REPORTED),
            State::Unavailable(_) => return None,
        };
        match contained(|| submit_once(renderer, editor, size)) {
            Ok(breakdown) => Some(breakdown),
            Err(reason) => {
                self.fail(reason);
                None
            }
        }
    }

    /// Complete the frame `submit` started: wait for the GPU to finish it, then read its pixels
    /// back. Returns `submitted` with those two times filled in, or `None` if the stage failed
    /// here and is now unavailable.
    ///
    /// Call this after every `submit`, outside the timed region. It is what makes sure each
    /// frame really is drawn, and that the next keystroke's submission meets an idle GPU
    /// instead of a queue of earlier frames.
    pub fn finish(&mut self, submitted: RenderBreakdown) -> Option<RenderBreakdown> {
        let (renderer, frame) = match &mut self.state {
            State::Ready { renderer, frame } => (renderer, frame),
            State::Null => return Some(submitted),
            State::Unavailable(_) => return None,
        };
        match contained(|| finish_once(renderer, frame)) {
            Ok((wait, readback)) => Some(RenderBreakdown {
                gpu_wait_ns: ns(wait),
                readback_ns: ns(readback),
                ..submitted
            }),
            Err(reason) => {
                self.fail(reason);
                None
            }
        }
    }

    #[cold]
    fn fail(&mut self, reason: String) {
        let broken = std::mem::replace(&mut self.state, State::Unavailable(reason));
        // Dropping a renderer that just panicked may panic again; contain that too.
        let _ = catch_unwind(AssertUnwindSafe(move || drop(broken)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stage on the real renderer, or `None` (with a visible note) on a machine without a
    /// usable GPU adapter.
    fn gpu_stage(test: &str) -> Option<RenderStage> {
        let stage = RenderStage::new(64, 48);
        if let Some(reason) = stage.unavailable_reason() {
            eprintln!("SKIPPED {test}: {reason}");
            return None;
        }
        Some(stage)
    }

    #[test]
    fn a_built_stage_submits_then_finishes_and_reports_a_breakdown() {
        let Some(mut stage) =
            gpu_stage("a_built_stage_submits_then_finishes_and_reports_a_breakdown")
        else {
            return;
        };
        assert_eq!(stage.size(), (64, 48));
        let info = stage.info();
        assert_eq!(info.warmup_frames, WARMUP_FRAMES);
        assert_eq!(info.unavailable, None);

        let mut editor = Editor::new();
        let submitted = stage.submit(&editor).expect("submitted");
        assert!(submitted.scene_build_ns.is_some());
        assert!(submitted.gpu_submit_ns.is_some_and(|ns| ns > 0));
        // Submission neither waits nor reads back.
        assert_eq!((submitted.gpu_wait_ns, submitted.readback_ns), (None, None));

        let finished = stage.finish(submitted).expect("finished");
        assert_eq!(finished.scene_build_ns, submitted.scene_build_ns);
        assert_eq!(finished.gpu_submit_ns, submitted.gpu_submit_ns);
        assert!(finished.gpu_wait_ns.is_some());
        assert!(finished.readback_ns.is_some_and(|ns| ns > 0));

        // The frame really was drawn: what was read back changes with the buffer.
        let pixels = |stage: &RenderStage| match &stage.state {
            State::Ready { frame, .. } => frame.pixels.clone(),
            _ => panic!("the stage is ready"),
        };
        let before = pixels(&stage);
        assert_eq!(before.len(), 64 * 48);
        editor.set_message("a message fills the echo area");
        let submitted = stage.submit(&editor).expect("submitted");
        stage.finish(submitted).expect("finished");
        assert_ne!(before, pixels(&stage));
    }

    #[test]
    fn a_null_stage_reports_a_render_without_a_breakdown() {
        let mut stage = RenderStage::null(8, 4);
        assert!(stage.is_available());
        let submitted = stage.submit(&Editor::new());
        assert_eq!(submitted, Some(RenderBreakdown::NOT_REPORTED));
        assert_eq!(
            stage.finish(RenderBreakdown::NOT_REPORTED),
            Some(RenderBreakdown::NOT_REPORTED)
        );
    }

    #[test]
    fn an_unavailable_stage_renders_nothing_and_keeps_its_reason() {
        let mut stage = RenderStage::unavailable("no GPU adapter");
        assert!(!stage.is_available());
        assert_eq!(stage.submit(&Editor::new()), None);
        assert_eq!(stage.finish(RenderBreakdown::NOT_REPORTED), None);
        assert_eq!(stage.unavailable_reason(), Some("no GPU adapter"));
        assert_eq!(stage.info().unavailable.as_deref(), Some("no GPU adapter"));
    }

    #[test]
    fn failing_makes_the_stage_unavailable_for_good() {
        let Some(mut stage) = gpu_stage("failing_makes_the_stage_unavailable_for_good") else {
            return;
        };
        stage.fail("the renderer panicked: device lost".to_owned());
        assert_eq!(stage.submit(&Editor::new()), None);
        assert_eq!(stage.finish(RenderBreakdown::NOT_REPORTED), None);
        assert_eq!(
            stage.unavailable_reason(),
            Some("the renderer panicked: device lost")
        );
    }

    #[test]
    fn renderer_errors_and_panics_are_contained() {
        assert_eq!(contained(|| Ok(7)), Ok(7));
        assert_eq!(
            contained(|| Err::<(), _>("too large".to_owned())),
            Err("the renderer failed: too large".to_owned())
        );
        assert_eq!(
            contained(|| -> Result<(), String> { panic!("device lost") }),
            Err("the renderer panicked: device lost".to_owned())
        );
    }

    #[test]
    fn panic_payloads_become_text() {
        let caught = catch_unwind(|| panic!("static text")).unwrap_err();
        assert_eq!(panic_text(caught), "static text");
        let caught = catch_unwind(|| panic!("formatted {}", 7)).unwrap_err();
        assert_eq!(panic_text(caught), "formatted 7");
        let caught = catch_unwind(|| std::panic::panic_any(42u8)).unwrap_err();
        assert_eq!(panic_text(caught), "panic with a non-string payload");
    }
}
