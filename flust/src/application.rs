use std::{fs::canonicalize, io::ErrorKind, path::PathBuf, process::ExitCode};

use dpi::Size;
use flust_engine::plugins::Plugin;
use flust_runner_api::{ApplicationAttributes, Backend, Renderer};
use thiserror::Error;
use tracing::warn;

#[cfg(feature = "flust-sctk")]
use flust_sctk::application::{
    SctkApplication, SctkApplicationCreateError, SctkApplicationRunError,
};

pub enum Application {
    #[cfg(feature = "flust-sctk")]
    Sctk(SctkApplication),
}

impl Application {
    pub fn builder() -> ApplicationBuilder {
        ApplicationBuilder::default()
    }

    pub fn new(attributes: ApplicationAttributes) -> Result<Application, ApplicationBuildError> {
        match attributes.backend.clone() {
            Backend::Sctk(config) => {
                #[cfg(feature = "flust-sctk")]
                return Ok(Application::Sctk(SctkApplication::new(attributes, config)?));

                #[cfg(not(feature = "flust-sctk"))]
                panic!("Failed to initialize sctk application. The 'flust-sctk' feature is not enabled");
            }
        }
    }

    /// Runs the application until it exits, and returns the exit code for
    /// the process: the one Dart asked for (`ServicesBinding.exitApplication`).
    pub fn run(self) -> Result<ExitCode, ApplicationRunError> {
        match self {
            #[cfg(feature = "flust-sctk")]
            Self::Sctk(app) => Ok(app.run()?),
        }
    }

    pub fn add_plugin<P>(&mut self, plugin: P)
    where
        P: Plugin + 'static,
    {
        match self {
            #[cfg(feature = "flust-sctk")]
            Self::Sctk(app) => app.add_plugin(plugin),
        }
    }
}

/// Configure application before creation.
///
/// You can access this from [`Application::builder`].
#[derive(Clone, Default)]
pub struct ApplicationBuilder {
    /// The attributes to use to create the application.
    pub(crate) attributes: ApplicationAttributes,
}

impl ApplicationBuilder {
    /// Builds the application.
    ///
    /// On Linux, the paths that weren't set default to the layout that
    /// `flutter build flust` gives a bundle, next to the binary:
    ///
    /// - [assets](Self::with_assets_path): `data/flutter_assets`;
    /// - [ICU data](Self::with_icu_data_path): `data/icudtl.dat`;
    /// - [AOT library](Self::with_aot_library_path): `lib/libapp.so`, which
    ///   only profile and release builds have;
    /// - [persistent cache](Self::with_persistent_cache_path):
    ///   `<app_id>` in the user's cache directory (`$XDG_CACHE_HOME`, or
    ///   `~/.cache`), if the app has an [app id](Self::with_app_id).
    ///   The engine keeps its cache in `flutter_engine` inside it.
    pub fn build(mut self) -> Result<Application, ApplicationBuildError> {
        #[cfg(target_os = "linux")]
        self.use_default_paths_if_empty();

        let application = Application::new(self.attributes)?;
        Ok(application)
    }

    pub fn with_backend(mut self, backend: Backend) -> Self {
        self.attributes.backend = backend;
        self
    }

    /// Whether the application starts with a window, the implicit view. On
    /// by default. An app that creates its windows itself, from Dart, turns
    /// it off: see [`BackendConfigSctk::startup_window`].
    ///
    /// This sets it on the current backend, so a later
    /// [`Self::with_backend`] replaces it.
    ///
    /// [`BackendConfigSctk::startup_window`]: flust_runner_api::BackendConfigSctk::startup_window
    pub fn with_startup_window(mut self, startup_window: bool) -> Self {
        match &mut self.attributes.backend {
            Backend::Sctk(config) => config.startup_window = startup_window,
        }
        self
    }

    /// Whether game controllers are read, and their buttons sent to the app
    /// as key events. On by default, with the `gamepad` feature.
    ///
    /// An application that reads controllers itself, such as in a
    /// [plugin](Application::add_plugin) for a library with its own input
    /// system, turns it off: see [`BackendConfigSctk::gamepad_input`].
    ///
    /// This sets it on the current backend, so a later
    /// [`Self::with_backend`] replaces it.
    ///
    /// [`BackendConfigSctk::gamepad_input`]: flust_runner_api::BackendConfigSctk::gamepad_input
    #[cfg(feature = "gamepad")]
    pub fn with_gamepad_input(mut self, gamepad_input: bool) -> Self {
        match &mut self.attributes.backend {
            Backend::Sctk(config) => config.gamepad_input = gamepad_input,
        }
        self
    }

    pub fn with_inner_size<S: Into<Size>>(mut self, size: S) -> Self {
        self.attributes.inner_size = Some(size.into());
        self
    }

    /// Whether the startup window starts fullscreen. Off by default.
    ///
    /// The window asks for it before it is first shown, so the compositor
    /// can give it the size of the output right away, and the first frame
    /// is drawn at that size. The compositor decides: it can refuse, and
    /// the window then has the size it would have had without.
    ///
    /// Compositors that only show one window at a time, such as gamescope,
    /// size a window to the output only if it asks for this.
    ///
    /// This is about the startup window only. A window that the app creates
    /// from Dart is made fullscreen from Dart, which can also turn it off
    /// again, with Flutter's windowing API (`setFullscreen`).
    pub fn with_fullscreen(mut self, fullscreen: bool) -> Self {
        self.attributes.fullscreen = fullscreen;
        self
    }

    pub fn with_title<T: Into<String>>(mut self, title: T) -> Self {
        self.attributes.title = Some(title.into());
        self
    }

    pub fn with_app_id<T: Into<String>>(mut self, app_id: T) -> Self {
        self.attributes.app_id = Some(app_id.into());
        self
    }

    pub fn with_arg(mut self, arg: String) -> Self {
        self.attributes.args.push(arg);
        self
    }

    pub fn with_args(mut self, args: Vec<String>) -> Self {
        for arg in args.into_iter() {
            self.attributes.args.push(arg);
        }
        self
    }

    /// Arguments for the Dart entrypoint: the `args` of
    /// `main(List<String> args)`. `flutter run --dart-entrypoint-args` passes
    /// them to the app's process, so an app forwards its own arguments with
    /// `.with_dart_entrypoint_args(std::env::args().skip(1).collect())`.
    ///
    /// Engine switches go to [`Self::with_args`] instead.
    pub fn with_dart_entrypoint_args(mut self, args: Vec<String>) -> Self {
        self.attributes.dart_entrypoint_args = args;
        self
    }

    /// The renderer to draw with. Impeller unless set.
    ///
    /// An `--enable-impeller` engine argument (see [`Self::with_arg`]) takes
    /// precedence, so that it can be switched without rebuilding the app.
    pub fn with_renderer(mut self, renderer: Renderer) -> Self {
        self.attributes.renderer = renderer;
        self
    }

    /// See [`Self::build`] for the default.
    pub fn with_aot_library_path<P: Into<PathBuf>>(mut self, path: P) -> Self {
        self.attributes.aot_library_path = path.into();
        self
    }

    /// See [`Self::build`] for the default.
    pub fn with_assets_path<P: Into<PathBuf>>(mut self, path: P) -> Self {
        self.attributes.assets_path = path.into();
        self
    }

    /// See [`Self::build`] for the default.
    pub fn with_icu_data_path<P: Into<PathBuf>>(mut self, path: P) -> Self {
        self.attributes.icu_data_path = path.into();
        self
    }

    /// See [`Self::build`] for the default.
    pub fn with_persistent_cache_path<P: Into<PathBuf>>(mut self, path: P) -> Self {
        self.attributes.persistent_cache_path = path.into();
        self
    }

    #[cfg(target_os = "linux")]
    fn use_default_paths_if_empty(&mut self) {
        let app_id = self.attributes.app_id.clone().unwrap_or_default();

        // Use `~/.cache/DESKTOP_APP_ID` as persistent cache dir if not
        // configured. This will have the effect of storing the engine cache
        // under `~/.cache/DESKTOP_APP_ID/flutter_engine`.
        if self.attributes.persistent_cache_path.as_os_str().is_empty() && !app_id.is_empty() {
            self.attributes.persistent_cache_path = dirs::cache_dir()
                .map(|cache_dir| cache_dir.join(app_id))
                .unwrap_or_default();
        }

        if !&self.attributes.assets_path.as_os_str().is_empty()
            && !&self.attributes.icu_data_path.as_os_str().is_empty()
            && !&self.attributes.aot_library_path.as_os_str().is_empty()
        {
            return;
        }

        let Ok(executable_dir) = get_executable_dir() else {
            warn!("Unable to resolve path for /proc/self/exe");
            return;
        };

        if self.attributes.aot_library_path.as_os_str().is_empty() {
            self.attributes.aot_library_path = executable_dir.join("lib").join("libapp.so");
        }

        if self.attributes.assets_path.as_os_str().is_empty() {
            self.attributes.assets_path = executable_dir.join("data").join("flutter_assets");
        }

        if self.attributes.icu_data_path.as_os_str().is_empty() {
            self.attributes.icu_data_path = executable_dir.join("data").join("icudtl.dat");
        }
    }
}

#[derive(Error, Debug)]
pub enum ApplicationBuildError {
    #[cfg(feature = "flust-sctk")]
    #[error(transparent)]
    SctkApplicationCreateError(#[from] SctkApplicationCreateError),
}

#[derive(Error, Debug)]
pub enum ApplicationRunError {
    #[cfg(feature = "flust-sctk")]
    #[error(transparent)]
    SctkApplicationRunError(#[from] SctkApplicationRunError),
}

#[cfg(target_os = "linux")]
pub fn get_executable_dir() -> Result<PathBuf, std::io::Error> {
    canonicalize("/proc/self/exe").and_then(|path| {
        path.parent()
            .map(|path| path.into())
            .ok_or(std::io::Error::from(ErrorKind::NotFound))
    })
}
