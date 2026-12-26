use std::{
    collections::HashMap,
    ffi::{c_void, CStr, CString},
    iter::zip,
    num::NonZeroU32,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};

use dpi::PhysicalSize;
use flust_accessibility::Accessibility;
use flust_engine::{
    compositor::{
        CompositorCollectBackingStoreError, CompositorCreateBackingStoreError,
        CompositorPresentError, FlutterCompositorHandler,
    },
    ffi::{
        FlutterBackingStore, FlutterBackingStoreConfig, FlutterBackingStoreDescription,
        FlutterKeyEventDeviceType, FlutterKeyEventType, FlutterLogicalKey,
        FlutterOpenGLBackingStore, FlutterOpenGLBackingStoreFramebuffer, FlutterOpenGLFramebuffer,
        FlutterOpenGLSurface, FlutterOpenGLTargetType, FlutterPhysicalKey, FlutterPresentViewInfo,
    },
    renderer::Renderer,
    tasks::TaskRunnerHandler,
    FlutterVsyncHandler,
};
use flust_engine_api::FlutterOpenGLHandler;
use flust_engine_sys::FlutterEngineGetCurrentTime;
use flust_glutin::{
    context::{Context, ResourceContext},
    gl,
    render::RenderContext,
};
use flust_plugins::{
    accessibility::{AccessibilityHandler, Announcement, Assertiveness},
    keyboard::{KeyboardStateError, KeyboardStateHandler},
    mousecursor::{MouseCursorError, MouseCursorHandler, SystemMouseCursor},
    platform::{AppSwitcherDescription, CopyError, ExitHandler, PlatformHandler, Reply},
    textinput::TextInputHandler,
};
use smithay_client_toolkit::{
    reexports::{
        calloop::{channel::Sender, LoopSignal},
        protocols::xdg::shell::client::xdg_toplevel::XdgToplevel,
    },
    seat::{
        keyboard::{KeyEvent, Keysym, Modifiers},
        pointer::{CursorIcon, PointerData, PointerDataExt, PointerThemeError, ThemedPointer},
    },
};
use thiserror::Error;
use tracing::{info, trace, warn};
use wayland_backend::client::ObjectId;
use wayland_client::{Connection, Proxy};

use crate::keyboard::{SctkKeyEvent, SctkLogicalKey, SctkPhysicalKey};

use crate::{
    clipboard::ClipboardRequest, egl::NonZeroU32PhysicalSize, frame_clock::FrameClock,
    window::SctkFlutterWindowInner,
};

const WINDOW_FRAMEBUFFER_ID: u32 = 0;

pub(crate) const FRAME_INTERVAL_60_HZ_IN_NANOS: u64 = 1_000_000_000 / 60; // 60Hz per second in nanos

/// The engine's OpenGL callbacks, for all windows. The engine draws every
/// view in the render context, current without a surface: a window's
/// surface is only made current to present a frame to it (see
/// `SctkFlutterWindowInner::present_frame`).
pub(crate) struct SctkOpenGLHandler {
    render_context: Arc<Mutex<RenderContext>>,
    resource_context: Mutex<ResourceContext>,
}

impl SctkOpenGLHandler {
    pub(crate) fn new(
        render_context: Arc<Mutex<RenderContext>>,
        resource_context: ResourceContext,
    ) -> Self {
        Self {
            render_context,
            resource_context: Mutex::new(resource_context),
        }
    }
}

// Note: These callbacks are executed on the *render* thread, except for
// `make_resource_current`, which is executed on the IO thread.
impl FlutterOpenGLHandler for SctkOpenGLHandler {
    fn present(&self) -> bool {
        // Not called: with a compositor, frames are presented with
        // `present_view`.
        false
    }

    fn make_current(&self) -> bool {
        self.render_context.lock().unwrap().make_current()
    }

    fn clear_current(&self) -> bool {
        self.render_context.lock().unwrap().make_not_current()
    }

    fn fbo_with_frame_info_callback(&self, _size: PhysicalSize<u32>) -> u32 {
        // Not called: with a compositor, frames are drawn to backing stores.
        WINDOW_FRAMEBUFFER_ID
    }

    fn make_resource_current(&self) -> bool {
        self.resource_context.lock().unwrap().make_current()
    }

    fn gl_proc_resolver(&self, proc: &CStr) -> *mut c_void {
        self.render_context.lock().unwrap().get_proc_address(proc) as _
    }
}

#[derive(Clone)]
pub struct SctkCompositorHandler {
    window: Weak<SctkFlutterWindowInner>,
    opengl_compositor: SctkOpenGLCompositor,
}

impl SctkCompositorHandler {
    pub(crate) fn new(
        window: Weak<SctkFlutterWindowInner>,
        framebuffer: &SctkOpenGLCompositorHandlerFramebuffer,
        opengl_target_type: FlutterOpenGLTargetType,
    ) -> Self {
        let opengl_compositor =
            SctkOpenGLCompositor::new(window.clone(), framebuffer, opengl_target_type);

        Self {
            window,
            opengl_compositor,
        }
    }
}

impl FlutterCompositorHandler for SctkCompositorHandler {
    fn present_view(&self, info: FlutterPresentViewInfo) -> Result<(), CompositorPresentError> {
        let window = self.window.upgrade().unwrap();

        // TODO: Support compositing layers and platform views.
        debug_assert!(info.layers.len() <= 1);

        // A frame without content has no size.
        let frame_size = info.layers.first().map(|layer| {
            debug_assert!(layer.offset.x == 0.0 && layer.offset.y == 0.0);

            // TODO: Investigate if conversion to `u32` is correct
            PhysicalSize::<u32>::new(
                layer.size.width.round() as u32,
                layer.size.height.round() as u32,
            )
        });

        if !self.opengl_compositor.can_present(&window, frame_size) {
            trace!("frame {:?} was not drawn: not presenting it", frame_size);
            return Ok(());
        }

        window.present_frame(frame_size, || match frame_size {
            Some(_) => self.opengl_compositor.draw_opengl_view(&info),
            None => self.opengl_compositor.clear(),
        })?;

        self.opengl_compositor.frame_presented()
    }

    fn create_backing_store(
        &self,
        config: FlutterBackingStoreConfig,
    ) -> Result<FlutterBackingStore, CompositorCreateBackingStoreError> {
        let opengl_backing_store = self.opengl_compositor.create_opengl_backing_store(config)?;
        let description = FlutterBackingStoreDescription::OpenGL(opengl_backing_store);
        let backing_store = FlutterBackingStore::new(description, config.view_id);

        Ok(backing_store)
    }

    fn collect_backing_store(
        &self,
        mut backing_store: FlutterBackingStore,
    ) -> Result<(), CompositorCollectBackingStoreError> {
        backing_store.drop_raw_user_data();

        let FlutterBackingStoreDescription::OpenGL(opengl_backing_store) =
            backing_store.description
        else {
            return Err(CompositorCollectBackingStoreError::CollectFailed(
                "Only OpenGL backing stores are currently implemented".into(),
            ));
        };

        self.opengl_compositor
            .collect_opengl_backing_store(opengl_backing_store)
    }
}

/// The `draw_opengl_view` and `clear` callbacks are run by
/// `SctkFlutterWindowInner::present_frame`, with the render context current
/// on the window's surface, and the locks of both held. The window swaps
/// the buffers afterwards.
trait SctkOpenGLCompositorHandler {
    /// Whether there is a frame of this size (`None`: without content) to
    /// present.
    fn can_present(
        &self,
        _window: &SctkFlutterWindowInner,
        _frame_size: Option<PhysicalSize<u32>>,
    ) -> bool {
        true
    }

    /// Puts the frame into the window's framebuffer.
    fn draw_opengl_view(&self, info: &FlutterPresentViewInfo)
        -> Result<(), CompositorPresentError>;

    fn create_opengl_backing_store(
        &self,
        config: FlutterBackingStoreConfig,
    ) -> Result<FlutterOpenGLBackingStore, CompositorCreateBackingStoreError>;

    fn collect_opengl_backing_store(
        &self,
        backing_store: FlutterOpenGLBackingStore,
    ) -> Result<(), CompositorCollectBackingStoreError>;

    /// Puts a frame without content into the window's framebuffer.
    fn clear(&self) -> Result<(), CompositorPresentError>;

    /// Called after a frame was presented or dropped.
    fn frame_presented(&self) -> Result<(), CompositorPresentError>;
}

/// What the framebuffer of a backing store is made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FramebufferLayout {
    /// A colour texture: all Skia needs.
    Texture,

    /// A colour texture, and a depth and stencil renderbuffer. Impeller
    /// draws into the framebuffer with the attachments it has, and needs
    /// stencil to fill paths and depth to clip: without them, a path is
    /// filled as its bounding box and clips other than rectangles have no
    /// effect.
    TextureWithDepthStencil,

    /// Multisampled colour, depth and stencil renderbuffers. Impeller
    /// antialiases by multisampling, and draws into a multisampled
    /// framebuffer as it does into any other. The blit to the window
    /// resolves it.
    Multisampled,
}

impl FramebufferLayout {
    /// The number of samples of a multisampled framebuffer, the one
    /// Impeller uses for its own.
    const SAMPLES: i32 = 4;

    /// The layout for `renderer`, with what the current context supports.
    ///
    /// A context current on this thread is required.
    fn for_renderer(gl: &gl::Gl, renderer: Renderer) -> Self {
        match renderer {
            Renderer::Skia => Self::Texture,
            Renderer::Impeller if supports_multisampled_renderbuffers(gl) => Self::Multisampled,
            Renderer::Impeller => Self::TextureWithDepthStencil,
        }
    }
}

/// Whether the current context can make the 4x multisampled renderbuffers
/// of `FramebufferLayout::Multisampled`: OpenGL (ES) 3 or newer.
///
/// `GL_EXT_multisampled_render_to_texture`, the other way Impeller can be
/// given a multisampled framebuffer, is not used: it is meant for tiled
/// GPUs, where it saves memory bandwidth, and could not be tried here.
fn supports_multisampled_renderbuffers(gl: &gl::Gl) -> bool {
    let mut major_version = 0;
    let mut max_samples = 0;
    unsafe {
        // `GL_MAJOR_VERSION` is unknown to OpenGL ES 2, which reports an
        // error and leaves the value alone.
        gl.GetIntegerv(gl::MAJOR_VERSION, &mut major_version);
        if major_version >= 3 {
            gl.GetIntegerv(gl::MAX_SAMPLES, &mut max_samples);
        }
        while gl.GetError() != gl::NO_ERROR {}
    }
    major_version >= 3 && max_samples >= FramebufferLayout::SAMPLES
}

/// Puts frames into windows from backing stores that are framebuffers of
/// the render context. The same for every window: created once, before the
/// engine runs, and cloned for each.
#[derive(Clone)]
pub(crate) struct SctkOpenGLCompositorHandlerFramebuffer {
    gl: gl::Gl,
    format: u32,
    layout: FramebufferLayout,
}

impl SctkOpenGLCompositorHandlerFramebuffer {
    /// Makes the render context current on this thread for a moment: it can
    /// not be current on another one.
    pub(crate) fn new(render_context: &Mutex<RenderContext>, renderer: Renderer) -> Self {
        let mut render_context = render_context.lock().unwrap();
        render_context.make_current();

        let gl = gl::Gl::load_with(|symbol| {
            let proc = CString::new(symbol).unwrap();
            render_context.get_proc_address(proc.as_c_str())
        });
        let layout = FramebufferLayout::for_renderer(&gl, renderer);

        render_context.make_not_current();

        info!("backing store framebuffers: {layout:?}");

        Self {
            gl,
            format: Context::get_supported_format(),
            layout,
        }
    }

    /// Deletes the framebuffer and its attachments.
    ///
    /// # Safety
    ///
    /// A context must be current.
    unsafe fn delete_framebuffer(&self, user_data: &FlutterOpenGLBackingStoreFramebuffer) {
        // Names that are 0 are ignored.
        self.gl.DeleteFramebuffers(1, &user_data.framebuffer_id);
        self.gl.DeleteTextures(1, &user_data.texture_id);
        self.gl
            .DeleteRenderbuffers(1, &user_data.color_renderbuffer_id);
        self.gl
            .DeleteRenderbuffers(1, &user_data.depth_stencil_renderbuffer_id);
    }

    /// Makes a renderbuffer of `format`, attached to the bound framebuffer at
    /// each of `attachments`. Returns its name.
    ///
    /// # Safety
    ///
    /// A context must be current, and the framebuffer bound.
    unsafe fn attach_renderbuffer(
        &self,
        format: gl::types::GLenum,
        size: (i32, i32),
        attachments: &[gl::types::GLenum],
    ) -> u32 {
        let mut renderbuffer_id = 0;
        self.gl.GenRenderbuffers(1, &mut renderbuffer_id);
        self.gl.BindRenderbuffer(gl::RENDERBUFFER, renderbuffer_id);
        match self.layout {
            FramebufferLayout::Multisampled => self.gl.RenderbufferStorageMultisample(
                gl::RENDERBUFFER,
                FramebufferLayout::SAMPLES,
                format,
                size.0,
                size.1,
            ),
            _ => self
                .gl
                .RenderbufferStorage(gl::RENDERBUFFER, format, size.0, size.1),
        }
        self.gl.BindRenderbuffer(gl::RENDERBUFFER, 0);
        for attachment in attachments {
            self.gl.FramebufferRenderbuffer(
                gl::FRAMEBUFFER,
                *attachment,
                gl::RENDERBUFFER,
                renderbuffer_id,
            );
        }
        renderbuffer_id
    }

    /// Makes a colour texture of `size`, attached to the bound framebuffer.
    /// Returns its name.
    ///
    /// # Safety
    ///
    /// A context must be current, and the framebuffer bound.
    unsafe fn attach_texture(&self, size: (i32, i32)) -> u32 {
        let mut texture_id = 0;
        self.gl.GenTextures(1, &mut texture_id);
        self.gl.BindTexture(gl::TEXTURE_2D, texture_id);
        for (name, value) in [
            (gl::TEXTURE_MIN_FILTER, gl::NEAREST),
            (gl::TEXTURE_MAG_FILTER, gl::NEAREST),
            (gl::TEXTURE_WRAP_S, gl::CLAMP_TO_EDGE),
            (gl::TEXTURE_WRAP_T, gl::CLAMP_TO_EDGE),
        ] {
            self.gl
                .TexParameteri(gl::TEXTURE_2D, name, value.try_into().unwrap());
        }
        self.gl.TexImage2D(
            gl::TEXTURE_2D,
            0,
            gl::RGBA8.try_into().unwrap(),
            size.0,
            size.1,
            0,
            gl::RGBA,
            gl::UNSIGNED_BYTE,
            std::ptr::null(),
        );
        self.gl.BindTexture(gl::TEXTURE_2D, 0);
        self.gl.FramebufferTexture2D(
            gl::FRAMEBUFFER,
            gl::COLOR_ATTACHMENT0,
            gl::TEXTURE_2D,
            texture_id,
            0,
        );
        texture_id
    }
}

impl SctkOpenGLCompositorHandler for SctkOpenGLCompositorHandlerFramebuffer {
    fn draw_opengl_view(
        &self,
        info: &FlutterPresentViewInfo,
    ) -> Result<(), CompositorPresentError> {
        let layer = info.layers.first().unwrap();
        let source_id = layer
            .content
            .get_opengl_backing_store_framebuffer_name()
            .ok_or(CompositorPresentError::PresentFailed(
                "Unable to retrieve framebuffer name from layer".into(),
            ))?;

        unsafe {
            // Disable the scissor test as it can affect blit operations.
            // Prevents regressions like: https://github.com/flutter/flutter/issues/140828
            // See OpenGL specification version 4.6, section 18.3.1.
            self.gl.Disable(gl::SCISSOR_TEST);

            self.gl.BindFramebuffer(gl::READ_FRAMEBUFFER, source_id);
            self.gl
                .BindFramebuffer(gl::DRAW_FRAMEBUFFER, WINDOW_FRAMEBUFFER_ID);

            let width = layer.size.width.round() as i32;
            let height = layer.size.height.round() as i32;

            // The window's framebuffer has the size of the frame: the window
            // resizes it to the frame it is about to present.
            self.gl.BlitFramebuffer(
                0,                    // srcX0
                0,                    // srcY0
                width,                // srcX1
                height,               // srcY1
                0,                    // dstX0
                0,                    // dstY0
                width,                // dstX1
                height,               // dstY1
                gl::COLOR_BUFFER_BIT, // mask
                gl::NEAREST,          // filter
            );
        }

        Ok(())
    }

    fn create_opengl_backing_store(
        &self,
        config: FlutterBackingStoreConfig,
    ) -> Result<FlutterOpenGLBackingStore, CompositorCreateBackingStoreError> {
        let mut user_data = FlutterOpenGLBackingStoreFramebuffer::new();
        let size = (
            config.size.width.round() as i32,
            config.size.height.round() as i32,
        );
        unsafe {
            self.gl.GenFramebuffers(1, &mut user_data.framebuffer_id);
            self.gl
                .BindFramebuffer(gl::FRAMEBUFFER, user_data.framebuffer_id);

            match self.layout {
                FramebufferLayout::Texture | FramebufferLayout::TextureWithDepthStencil => {
                    user_data.texture_id = self.attach_texture(size);
                }
                FramebufferLayout::Multisampled => {
                    user_data.color_renderbuffer_id =
                        self.attach_renderbuffer(gl::RGBA8, size, &[gl::COLOR_ATTACHMENT0]);
                }
            }

            if self.layout != FramebufferLayout::Texture {
                user_data.depth_stencil_renderbuffer_id = self.attach_renderbuffer(
                    gl::DEPTH24_STENCIL8,
                    size,
                    &[gl::DEPTH_ATTACHMENT, gl::STENCIL_ATTACHMENT],
                );
            }

            let status = self.gl.CheckFramebufferStatus(gl::FRAMEBUFFER);
            self.gl.BindFramebuffer(gl::FRAMEBUFFER, 0);
            if status != gl::FRAMEBUFFER_COMPLETE {
                self.delete_framebuffer(&user_data);
                return Err(CompositorCreateBackingStoreError::CreateFailed(format!(
                    "incomplete {:?} framebuffer (status {status:#x})",
                    self.layout
                )));
            }
        };

        let framebuffer = FlutterOpenGLFramebuffer::new(self.format, user_data);

        Ok(FlutterOpenGLBackingStore::Framebuffer(framebuffer))
    }

    fn collect_opengl_backing_store(
        &self,
        backing_store: FlutterOpenGLBackingStore,
    ) -> Result<(), CompositorCollectBackingStoreError> {
        let FlutterOpenGLBackingStore::Framebuffer(mut framebuffer) = backing_store else {
            return Err(CompositorCollectBackingStoreError::CollectFailed(
                "Unexpected OpenGL backing store type received in collect callback for framebuffer type"
                    .into(),
            ));
        };

        unsafe { self.delete_framebuffer(&framebuffer.user_data) };

        framebuffer.drop_raw_user_data();

        Ok(())
    }

    fn clear(&self) -> Result<(), CompositorPresentError> {
        unsafe {
            self.gl
                .BindFramebuffer(gl::DRAW_FRAMEBUFFER, WINDOW_FRAMEBUFFER_ID);
            self.gl.ClearColor(0.0, 0.0, 0.0, 0.0);
            self.gl
                .Clear(gl::COLOR_BUFFER_BIT | gl::DEPTH_BUFFER_BIT | gl::STENCIL_BUFFER_BIT);
        };

        Ok(())
    }

    fn frame_presented(&self) -> Result<(), CompositorPresentError> {
        Ok(())
    }
}

#[derive(Clone)]
struct SctkOpenGLCompositorHandlerSurface {
    window: Weak<SctkFlutterWindowInner>,
}

impl SctkOpenGLCompositorHandlerSurface {
    pub fn new(window: Weak<SctkFlutterWindowInner>) -> Self {
        Self { window }
    }
}

impl SctkOpenGLCompositorHandler for SctkOpenGLCompositorHandlerSurface {
    fn can_present(
        &self,
        window: &SctkFlutterWindowInner,
        frame_size: Option<PhysicalSize<u32>>,
    ) -> bool {
        // Only what the engine has drawn into the window's framebuffer: a
        // frame that `make_current_callback` turned down is not in it, and
        // neither is a frame without content.
        let drawn = window.take_surface_frame();
        drawn.is_some() && drawn == frame_size
    }

    fn draw_opengl_view(
        &self,
        _info: &FlutterPresentViewInfo,
    ) -> Result<(), CompositorPresentError> {
        // The engine has drawn the frame into the window's framebuffer.
        Ok(())
    }

    fn create_opengl_backing_store(
        &self,
        config: FlutterBackingStoreConfig,
    ) -> Result<FlutterOpenGLBackingStore, CompositorCreateBackingStoreError> {
        trace!(
            "create opengl backing store: {}x{}",
            config.size.width,
            config.size.height
        );
        let size = PhysicalSize::<u32>::new(
            config.size.width.round() as u32,
            config.size.height.round() as u32,
        )
        .non_zero()
        .ok_or(CompositorCreateBackingStoreError::CreateFailed(
            "Backing store without a size".into(),
        ))?;

        let target = Box::new(SurfaceTarget {
            window: self.window.clone(),
            size,
        });
        let user_data = Box::into_raw(target) as *mut std::ffi::c_void;

        let surface = FlutterOpenGLSurface {
            user_data,
            make_current_callback,
            clear_current_callback,
            destruction_callback,
            format: Context::get_supported_format(),
        };

        Ok(FlutterOpenGLBackingStore::Surface(surface))
    }

    fn collect_opengl_backing_store(
        &self,
        backing_store: FlutterOpenGLBackingStore,
    ) -> Result<(), CompositorCollectBackingStoreError> {
        trace!("collect opengl backing store");

        let FlutterOpenGLBackingStore::Surface(surface) = backing_store else {
            return Err(CompositorCollectBackingStoreError::CollectFailed(
                "Unexpected OpenGL backing store type received in collect callback for surface type"
                    .into(),
            ));
        };

        unsafe { drop(Box::from_raw(surface.user_data as *mut SurfaceTarget)) };

        Ok(())
    }

    fn clear(&self) -> Result<(), CompositorPresentError> {
        Ok(()) // no-op
    }

    fn frame_presented(&self) -> Result<(), CompositorPresentError> {
        Ok(())
    }
}

/// User data of a backing store that is the window's surface itself: what
/// the engine draws into it goes to the window's framebuffer.
struct SurfaceTarget {
    window: Weak<SctkFlutterWindowInner>,
    /// The size of the frames the engine draws into this backing store.
    size: PhysicalSize<NonZeroU32>,
}

/// Called before the engine draws a frame into the window's surface.
/// Returning false cancels the frame.
pub extern "C" fn make_current_callback(
    user_data: *mut c_void,
    _opengl_state_changed: *mut bool,
) -> bool {
    let target = unsafe { &*(user_data as *const SurfaceTarget) };
    target
        .window
        .upgrade()
        .is_some_and(|window| window.begin_surface_frame(target.size))
}

/// Called when the engine is done drawing into the window's surface.
pub extern "C" fn clear_current_callback(
    _user_data: *mut c_void,
    _opengl_state_changed: *mut bool,
) -> bool {
    // The context stays current: making it current again would have Mesa
    // pick the buffer for the next frame before the size of that frame is
    // known. See `SctkFlutterWindowInner::present_frame`.
    true
}

pub extern "C" fn destruction_callback(_user_data: *mut c_void) {
    trace!("destruction_callback");
}

#[derive(Clone)]
enum SctkOpenGLCompositor {
    Framebuffer(Box<SctkOpenGLCompositorHandlerFramebuffer>),
    Surface(SctkOpenGLCompositorHandlerSurface),
}

impl SctkOpenGLCompositor {
    fn new(
        window: Weak<SctkFlutterWindowInner>,
        framebuffer: &SctkOpenGLCompositorHandlerFramebuffer,
        opengl_target_type: FlutterOpenGLTargetType,
    ) -> Self {
        match opengl_target_type {
            FlutterOpenGLTargetType::Framebuffer => {
                Self::Framebuffer(Box::new(framebuffer.clone()))
            }
            FlutterOpenGLTargetType::Texture => unimplemented!(
                "`FlutterOpenGLTargetType::Texture` is not currently implemented for SCTK backend"
            ),
            FlutterOpenGLTargetType::Surface => {
                Self::Surface(SctkOpenGLCompositorHandlerSurface::new(window))
            }
        }
    }
}

impl SctkOpenGLCompositorHandler for SctkOpenGLCompositor {
    fn can_present(
        &self,
        window: &SctkFlutterWindowInner,
        frame_size: Option<PhysicalSize<u32>>,
    ) -> bool {
        match self {
            SctkOpenGLCompositor::Framebuffer(handler) => handler.can_present(window, frame_size),
            SctkOpenGLCompositor::Surface(handler) => handler.can_present(window, frame_size),
        }
    }

    fn draw_opengl_view(
        &self,
        info: &FlutterPresentViewInfo,
    ) -> Result<(), CompositorPresentError> {
        match self {
            SctkOpenGLCompositor::Framebuffer(handler) => handler.draw_opengl_view(info),
            SctkOpenGLCompositor::Surface(handler) => handler.draw_opengl_view(info),
        }
    }

    fn create_opengl_backing_store(
        &self,
        config: FlutterBackingStoreConfig,
    ) -> Result<FlutterOpenGLBackingStore, CompositorCreateBackingStoreError> {
        match self {
            SctkOpenGLCompositor::Framebuffer(handler) => {
                handler.create_opengl_backing_store(config)
            }
            SctkOpenGLCompositor::Surface(handler) => handler.create_opengl_backing_store(config),
        }
    }

    fn collect_opengl_backing_store(
        &self,
        backing_store: FlutterOpenGLBackingStore,
    ) -> Result<(), CompositorCollectBackingStoreError> {
        match self {
            SctkOpenGLCompositor::Framebuffer(handler) => {
                handler.collect_opengl_backing_store(backing_store)
            }
            SctkOpenGLCompositor::Surface(handler) => {
                handler.collect_opengl_backing_store(backing_store)
            }
        }
    }

    fn clear(&self) -> Result<(), CompositorPresentError> {
        match self {
            SctkOpenGLCompositor::Framebuffer(handler) => handler.clear(),
            SctkOpenGLCompositor::Surface(handler) => handler.clear(),
        }
    }

    fn frame_presented(&self) -> Result<(), CompositorPresentError> {
        match self {
            SctkOpenGLCompositor::Framebuffer(handler) => handler.frame_presented(),
            SctkOpenGLCompositor::Surface(handler) => handler.frame_presented(),
        }
    }
}

// TODO(multi-view): Add support for multi-view vsync once it is supported
// upstream:
// https://github.com/flutter/flutter/issues/142845#issuecomment-1955345110
pub struct SctkVsyncHandler {
    frame_clock: FrameClock,
}

impl SctkVsyncHandler {
    pub(crate) fn new(frame_clock: FrameClock) -> Self {
        Self { frame_clock }
    }
}

impl FlutterVsyncHandler for SctkVsyncHandler {
    // Note: This callback is executed on the UI thread, which is the platform
    // thread. It can be called from within a call into the engine, while Dart
    // runs.
    fn request_frame_callback(&self, baton: isize) {
        trace!("[baton: {}] vsync requested", baton);
        self.frame_clock.request_vsync(baton);
    }
}

pub struct SctkPlatformTaskHandler {
    signal: LoopSignal,
}

impl SctkPlatformTaskHandler {
    pub fn new(signal: LoopSignal) -> Self {
        Self { signal }
    }
}

impl TaskRunnerHandler for SctkPlatformTaskHandler {
    fn wake(&self) {
        self.signal.wakeup();
    }
}

/// Ends the event loop when Dart decides that the application exits.
pub struct SctkExitHandler {
    exit_code: Arc<parking_lot::Mutex<Option<i32>>>,
    signal: LoopSignal,
}

impl SctkExitHandler {
    /// `exit_code` is set once the application is to exit.
    pub fn new(exit_code: Arc<parking_lot::Mutex<Option<i32>>>, signal: LoopSignal) -> Self {
        Self { exit_code, signal }
    }
}

impl ExitHandler for SctkExitHandler {
    fn exit_application(&mut self, exit_code: i32) {
        // The first exit stands.
        self.exit_code.lock().get_or_insert(exit_code);
        self.signal.wakeup();
    }
}

pub(crate) struct SctkPlatformHandler {
    /// The startup window, if the application has one. The
    /// `flutter/platform` messages that are about a window name none: they
    /// are about this one. Windows created from Dart get their title from
    /// the windowing API.
    startup_xdg_toplevel: Option<XdgToplevel>,
    /// Not handled here: that takes the application's state.
    clipboard_requests: Sender<ClipboardRequest>,
}

impl SctkPlatformHandler {
    pub(crate) fn new(
        startup_xdg_toplevel: Option<XdgToplevel>,
        clipboard_requests: Sender<ClipboardRequest>,
    ) -> Self {
        Self {
            startup_xdg_toplevel,
            clipboard_requests,
        }
    }

    fn request_clipboard(&self, request: ClipboardRequest) {
        if self.clipboard_requests.send(request).is_err() {
            warn!("the clipboard was used after the application ended");
        }
    }
}

impl PlatformHandler for SctkPlatformHandler {
    fn set_application_switcher_description(&mut self, description: AppSwitcherDescription) {
        match &self.startup_xdg_toplevel {
            Some(xdg_toplevel) => xdg_toplevel.set_title(description.label),
            None => trace!("no startup window to set the title of"),
        }
    }

    fn set_clipboard_data(&mut self, text: String, reply: Reply<Result<(), CopyError>>) {
        self.request_clipboard(ClipboardRequest::Copy(text, reply));
    }

    fn get_clipboard_data(&mut self, _mime: &str, reply: Reply<Option<String>>) {
        self.request_clipboard(ClipboardRequest::Paste(reply));
    }

    fn clipboard_has_strings(&mut self, reply: Reply<bool>) {
        self.request_clipboard(ClipboardRequest::HasText(reply));
    }
}

pub struct SctkMouseCursorHandler {
    conn: Connection,
    themed_pointer: Option<ThemedPointer>,
    /// Whether it was logged that the theme does not even have the default
    /// cursor.
    warned_about_theme: bool,
}

impl SctkMouseCursorHandler {
    pub fn new(conn: Connection) -> Self {
        Self {
            conn,
            themed_pointer: None,
            warned_about_theme: false,
        }
    }

    pub(crate) fn set_themed_pointer(&mut self, themed_pointer: Option<ThemedPointer>) {
        self.themed_pointer = themed_pointer;
    }

    pub(crate) fn remove_themed_pointer_for_seat(&mut self, seat_id: ObjectId) {
        let themed_pointer_belongs_to_seat = self
            .themed_pointer
            .as_ref()
            .and_then(|themed_pointer| {
                themed_pointer
                    .pointer()
                    .data::<PointerData>()
                    .map(|data| data.pointer_data().seat().id() == seat_id)
            })
            .unwrap_or_default();

        if themed_pointer_belongs_to_seat {
            self.themed_pointer = None;
        }
    }
}

impl MouseCursorHandler for SctkMouseCursorHandler {
    fn activate_system_cursor(&mut self, kind: SystemMouseCursor) -> Result<(), MouseCursorError> {
        let Some(themed_pointer) = self.themed_pointer.as_ref() else {
            warn!("[plugin: mousecursor] Unable to update cursor: themed pointer is empty");
            return Err(MouseCursorError);
        };

        let cursor: SctkMouseCursor = kind.into();

        let Some(icon) = cursor.icon else {
            return themed_pointer.hide_cursor().or(Err(MouseCursorError));
        };

        match set_cursor_or_default(icon, |icon| themed_pointer.set_cursor(&self.conn, icon)) {
            // There is nothing the app can do about the theme of the system.
            Err(PointerThemeError::CursorNotFound) => {
                if !self.warned_about_theme {
                    self.warned_about_theme = true;
                    warn!("[plugin: mousecursor] The cursor theme has no default cursor");
                }
                Ok(())
            }
            result => result.or(Err(MouseCursorError)),
        }
    }
}

/// Sets `icon`, or the default cursor if the theme does not have it.
///
/// Only matters without the cursor shape protocol: with it, the compositor
/// draws the cursor, and the theme is not read.
fn set_cursor_or_default(
    icon: CursorIcon,
    set_cursor: impl Fn(CursorIcon) -> Result<(), PointerThemeError>,
) -> Result<(), PointerThemeError> {
    match set_cursor(icon) {
        Err(PointerThemeError::CursorNotFound) if icon != CursorIcon::Default => {
            set_cursor(CursorIcon::Default)
        }
        result => result,
    }
}

struct SctkMouseCursor {
    icon: Option<CursorIcon>,
}

impl From<SystemMouseCursor> for SctkMouseCursor {
    fn from(kind: SystemMouseCursor) -> Self {
        let icon = match kind {
            SystemMouseCursor::Click => Some(CursorIcon::Pointer),
            SystemMouseCursor::Alias => Some(CursorIcon::Alias),
            SystemMouseCursor::AllScroll => Some(CursorIcon::Default),
            SystemMouseCursor::Basic => Some(CursorIcon::Default),
            SystemMouseCursor::Cell => Some(CursorIcon::Cell),
            SystemMouseCursor::ContextMenu => Some(CursorIcon::ContextMenu),
            SystemMouseCursor::Copy => Some(CursorIcon::Copy),
            SystemMouseCursor::Disappearing => Some(CursorIcon::Default), // fallback
            SystemMouseCursor::Forbidden => Some(CursorIcon::NotAllowed),
            SystemMouseCursor::Grab => Some(CursorIcon::Grab),
            SystemMouseCursor::Grabbing => Some(CursorIcon::Grabbing),
            SystemMouseCursor::Help => Some(CursorIcon::Help),
            SystemMouseCursor::Move => Some(CursorIcon::Move),
            SystemMouseCursor::NoDrop => Some(CursorIcon::NoDrop),
            SystemMouseCursor::None => None,
            SystemMouseCursor::Precise => Some(CursorIcon::Crosshair),
            SystemMouseCursor::Progress => Some(CursorIcon::Progress),
            SystemMouseCursor::ResizeColumn => Some(CursorIcon::ColResize),
            SystemMouseCursor::ResizeDown => Some(CursorIcon::SResize),
            SystemMouseCursor::ResizeDownLeft => Some(CursorIcon::SwResize),
            SystemMouseCursor::ResizeDownRight => Some(CursorIcon::SeResize),
            SystemMouseCursor::ResizeLeft => Some(CursorIcon::WResize),
            SystemMouseCursor::ResizeLeftRight => Some(CursorIcon::EwResize),
            SystemMouseCursor::ResizeRight => Some(CursorIcon::EResize),
            SystemMouseCursor::ResizeRow => Some(CursorIcon::RowResize),
            SystemMouseCursor::ResizeUp => Some(CursorIcon::NResize),
            SystemMouseCursor::ResizeUpDown => Some(CursorIcon::NsResize),
            SystemMouseCursor::ResizeUpLeft => Some(CursorIcon::NwResize),
            SystemMouseCursor::ResizeUpLeftDownRight => Some(CursorIcon::NwseResize),
            SystemMouseCursor::ResizeUpRight => Some(CursorIcon::NeResize),
            SystemMouseCursor::ResizeUpRightDownLeft => Some(CursorIcon::NeswResize),
            SystemMouseCursor::Text => Some(CursorIcon::Text),
            SystemMouseCursor::VerticalText => Some(CursorIcon::VerticalText),
            SystemMouseCursor::Wait => Some(CursorIcon::Wait),
            SystemMouseCursor::ZoomIn => Some(CursorIcon::ZoomIn),
            SystemMouseCursor::ZoomOut => Some(CursorIcon::ZoomOut),
        };

        Self { icon }
    }
}

pub struct SctkAccessibilityHandler {
    accessibility: Accessibility,
}

impl SctkAccessibilityHandler {
    pub fn new(accessibility: Accessibility) -> Self {
        Self { accessibility }
    }
}

impl AccessibilityHandler for SctkAccessibilityHandler {
    fn announce(&mut self, announcement: Announcement) {
        self.accessibility.announce(
            announcement.view_id,
            &announcement.message,
            announcement.assertiveness == Assertiveness::Assertive,
        );
    }
}

#[derive(Default)]
pub struct SctkTextInputHandler {}

impl SctkTextInputHandler {
    pub fn new() -> Self {
        Default::default()
    }
}

impl TextInputHandler for SctkTextInputHandler {
    fn show(&mut self) {}

    fn hide(&mut self) {}
}

#[derive(Error, Debug)]
pub enum SctkPressedStateError {
    #[error("Inconsistent pressed state")]
    InconsistentState,
}

#[derive(Default)]
pub struct SctkKeyboardHandler {
    pressed_state: HashMap<FlutterPhysicalKey, KeyEvent>,
}

impl SctkKeyboardHandler {
    pub(crate) fn new() -> Self {
        Default::default()
    }

    pub(crate) fn press_key(&mut self, event: KeyEvent) -> Result<(), SctkPressedStateError> {
        let physical = SctkPhysicalKey::new(event.raw_code);

        match self.pressed_state.insert(physical.into(), event) {
            Some(_) => Err(SctkPressedStateError::InconsistentState),
            None => Ok(()),
        }
    }

    pub(crate) fn release_key(
        &mut self,
        event: &KeyEvent,
    ) -> Result<Keysym, SctkPressedStateError> {
        let physical = SctkPhysicalKey::new(event.raw_code);

        match self.pressed_state.remove(&physical.into()) {
            Some(event) => Ok(event.keysym),
            None => Err(SctkPressedStateError::InconsistentState),
        }
    }

    pub(crate) fn sync_keyboard_enter_state(
        &mut self,
        raw: &[u32],
        keysyms: &[Keysym],
    ) -> Vec<SctkKeyEvent> {
        let current_time = unsafe { FlutterEngineGetCurrentTime() };
        let time = Duration::from_nanos(current_time).as_millis() as u32;

        let pressed_keys: Vec<_> = zip(raw, keysyms)
            .map(|(&raw_code, &keysym)| KeyEvent {
                raw_code,
                keysym,
                utf8: None,
                time,
            })
            .collect();

        // Extraneous events from `pressed_state` need to be synthesized "up"
        let mut to_be_released: Vec<SctkKeyEvent> = Vec::new();
        self.pressed_state.retain(|_, event| {
            let retain = pressed_keys
                .iter()
                .any(|pressed_key| pressed_key.raw_code == event.raw_code);
            if !retain {
                to_be_released.push(SctkKeyEvent::new(
                    FlutterKeyEventDeviceType::Keyboard,
                    event.clone(),
                    FlutterKeyEventType::Up,
                    Some(event.keysym),
                    Modifiers::default(), // Unused for synthesized events
                    true,
                ));
            }

            retain
        });

        // Missing events from `pressed_state` need to be synthesized "down"
        let to_be_pressed: Vec<_> = pressed_keys
            .iter()
            .filter_map(|event| {
                if self
                    .pressed_state
                    .insert(SctkPhysicalKey::new(event.raw_code).into(), event.clone())
                    .is_some()
                {
                    return None;
                }

                Some(SctkKeyEvent::new(
                    FlutterKeyEventDeviceType::Keyboard,
                    event.clone(),
                    FlutterKeyEventType::Down,
                    None,
                    Modifiers::default(), // Unused for synthesized events
                    true,
                ))
            })
            .collect();

        [to_be_pressed, to_be_released].concat()
    }
}

impl KeyboardStateHandler for SctkKeyboardHandler {
    fn get_keyboard_state(
        &self,
    ) -> Result<HashMap<FlutterPhysicalKey, FlutterLogicalKey>, KeyboardStateError> {
        let state: HashMap<FlutterPhysicalKey, FlutterLogicalKey> = self
            .pressed_state
            .iter()
            .map(|(physical_key, event)| {
                (
                    physical_key.clone(),
                    SctkLogicalKey::new(event.keysym).into(),
                )
            })
            .collect();

        Ok(state)
    }
}

pub type SctkAsyncResult = Result<(), SctkAsyncError>;

#[derive(Error, Debug)]
pub enum SctkAsyncError {
    #[error(transparent)]
    AshpdError(#[from] ashpd::Error),
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    /// Sets `icon` with a theme that only has the cursors in `theme`. Returns
    /// the result, and the cursors that were asked for.
    fn set_cursor(
        icon: CursorIcon,
        theme: &[CursorIcon],
    ) -> (Result<(), PointerThemeError>, Vec<CursorIcon>) {
        let asked = RefCell::new(Vec::new());
        let result = set_cursor_or_default(icon, |icon| {
            asked.borrow_mut().push(icon);
            if theme.contains(&icon) {
                Ok(())
            } else {
                Err(PointerThemeError::CursorNotFound)
            }
        });
        (result, asked.into_inner())
    }

    #[test]
    fn a_cursor_of_the_theme_is_set() {
        let (result, asked) = set_cursor(
            CursorIcon::Pointer,
            &[CursorIcon::Default, CursorIcon::Pointer],
        );
        assert!(result.is_ok());
        assert_eq!(asked, [CursorIcon::Pointer]);
    }

    #[test]
    fn a_cursor_that_the_theme_lacks_becomes_the_default_one() {
        let (result, asked) = set_cursor(CursorIcon::Pointer, &[CursorIcon::Default]);
        assert!(result.is_ok());
        assert_eq!(asked, [CursorIcon::Pointer, CursorIcon::Default]);
    }

    #[test]
    fn a_theme_without_a_default_cursor_is_reported() {
        let (result, asked) = set_cursor(CursorIcon::Pointer, &[]);
        assert!(matches!(result, Err(PointerThemeError::CursorNotFound)));
        assert_eq!(asked, [CursorIcon::Pointer, CursorIcon::Default]);

        // The default cursor is not tried twice.
        let (result, asked) = set_cursor(CursorIcon::Default, &[]);
        assert!(matches!(result, Err(PointerThemeError::CursorNotFound)));
        assert_eq!(asked, [CursorIcon::Default]);
    }

    #[test]
    fn other_errors_do_not_fall_back() {
        let asked = RefCell::new(Vec::new());
        let result = set_cursor_or_default(CursorIcon::Pointer, |icon| {
            asked.borrow_mut().push(icon);
            Err(PointerThemeError::MissingEnterSerial)
        });
        assert!(matches!(result, Err(PointerThemeError::MissingEnterSerial)));
        assert_eq!(asked.into_inner(), [CursorIcon::Pointer]);
    }
}
