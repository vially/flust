use bindgen::EnumVariation;
use flust_build::{EngineLibraryBuild, EngineVersionManager, FlutterSDK};
use flust_sdk_api::{FlutterBuildMode, FlutterTargetArch};
use std::{
    fs,
    path::{Path, PathBuf},
};
use thiserror::Error;

const FLUTTER_SDK_MISSING_NO_REBUILD_WARNING: &str = "Flutter SDK path could not be determined. \
Linking to the Flutter engine library might not work as expected.";

fn main() {
    // Print errors with `Display`: returning them from `main` would print
    // their `Debug` form, which hides the explanation.
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), BuildError> {
    BindingsBuilder::generate("flust-engine-sys.rs")?;

    // TODO: Investigate if it is possible to set the `rpath` on the *app binary*
    // using an instruction like: `cargo::rustc-link-arg=-Wl,-rpath,$ORIGIN`
    CargoInstruction::rustc_link_lib("flutter_engine");
    CargoInstruction::rerun_if_changed("embedder.h");
    CargoInstruction::rerun_if_changed("src/lib.rs");
    CargoInstruction::rerun_if_env_changed("FLUST_BUILD_MODE");
    CargoInstruction::rerun_if_env_changed("FLUTTER_ENGINE_LIB_PATH");
    CargoInstruction::rerun_if_env_changed("FLUTTER_ROOT");
    // The build mode of the engine library, for `ENGINE_BUILD_MODE`.
    println!(
        "cargo::rustc-env=FLUST_ENGINE_BUILD_MODE={}",
        FlutterBuildMode::from_env()
    );

    let engine_build_context = EngineLibraryBuildContext::from_cargo_build_env();
    let library_path = engine_build_context.ensure_library_is_installed()?;
    engine_build_context.print_extra_cargo_instructions(&library_path);
    engine_build_context.symlink_to_target_dir(&library_path)?;

    Ok(())
}

enum EngineLibraryLocation {
    Path(PathBuf),
    Build(EngineLibraryBuild),
}

struct EngineLibraryBuildContext {
    engine_library: EngineLibraryLocation,
    flutter: Option<FlutterSDK>,
    library_name: &'static str,
}

impl EngineLibraryBuildContext {
    fn from_cargo_build_env() -> EngineLibraryBuildContext {
        let flutter = FlutterSDK::auto_detect().ok();

        let library_name = match std::env::var("CARGO_CFG_TARGET_OS").unwrap().as_str() {
            "linux" => "libflutter_engine.so",
            "macos" => "libflutter_engine.dylib",
            "windows" => "flutter_engine.lib",
            _ => panic!("Unsupported target OS"),
        };

        let engine_library_location = match std::env::var("FLUTTER_ENGINE_LIB_PATH").ok() {
            Some(library_path) => EngineLibraryLocation::Path(PathBuf::from(library_path)),
            None => {
                let release = flutter
                    .as_ref()
                    .and_then(|flutter| flutter.release().ok())
                    .expect("Failed to determine Flutter release");
                let build_mode = FlutterBuildMode::from_env();
                let target = FlutterTargetArch::from_cargo_target();

                EngineLibraryLocation::Build(EngineLibraryBuild::new(
                    release,
                    target,
                    build_mode,
                    library_name,
                ))
            }
        };

        EngineLibraryBuildContext {
            flutter,
            engine_library: engine_library_location,
            library_name,
        }
    }

    /// Returns the path of the engine library, downloading it first if it is
    /// not in the cache yet.
    fn ensure_library_is_installed(&self) -> Result<PathBuf, BuildError> {
        match &self.engine_library {
            EngineLibraryLocation::Path(library_path) => Ok(library_path.join(self.library_name)),
            EngineLibraryLocation::Build(engine_build) => Ok(
                EngineVersionManager::ensure_library_version_is_installed(engine_build)?,
            ),
        }
    }

    fn target_build_dir(&self) -> PathBuf {
        // `OUT_DIR` is `./target/<profile>/build/<pkg>-<hash>/out`, or
        // `./target/<profile>/build/<pkg>/<hash>/out` with Cargo's newer
        // build-dir layout, so the profile directory is the parent of the
        // closest `build` ancestor rather than a fixed number of levels up.
        let out_dir =
            PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR environment variable not set"));
        out_dir
            .ancestors()
            .find(|dir| dir.file_name().is_some_and(|name| name == "build"))
            .and_then(Path::parent)
            .expect("Unable to determine target build directory from OUT_DIR")
            .into()
    }

    fn print_extra_cargo_instructions(&self, library_path: &Path) {
        let library_dir = library_path.parent().unwrap();
        CargoInstruction::rustc_link_search(&library_dir.display().to_string());

        // With an explicit library, the engine version of the SDK doesn't
        // matter. Every `flutter` command touches the file it is read from, so
        // watching it would rebuild all of Flust on each `flutter build flust`.
        if matches!(self.engine_library, EngineLibraryLocation::Path(_)) {
            return;
        }

        let Some(flutter) = self.flutter.as_ref() else {
            CargoInstruction::warning(FLUTTER_SDK_MISSING_NO_REBUILD_WARNING);
            return;
        };

        let engine_version_path = flutter.engine_version_path().display().to_string();
        CargoInstruction::rerun_if_changed(&engine_version_path);
    }

    fn symlink_to_target_dir(&self, library_path: &Path) -> Result<(), BuildError> {
        let target_lib_dir = self.target_build_dir().join("lib");
        std::fs::create_dir_all(&target_lib_dir)?;

        let target_engine_library_path = target_lib_dir.join(self.library_name);

        // `target_engine_library_path.exists()` should *not* be used here
        // because it will return `false` if the path is a symlink that points
        // to a file that does not exist.
        if fs::symlink_metadata(&target_engine_library_path).is_ok() {
            std::fs::remove_file(&target_engine_library_path)?;
        }

        // Note: Symlinking the engine library to the target directory ensures
        // `cargo run`/`cargo test` will be able to find the engine library
        // without having to set the `LD_LIBRARY_PATH` environment variable.
        //
        // Docs: https://doc.rust-lang.org/cargo/reference/environment-variables.html#dynamic-library-paths
        std::os::unix::fs::symlink(library_path, target_engine_library_path)?;

        Ok(())
    }
}

#[derive(Error, Debug)]
pub enum BuildError {
    #[error(transparent)]
    Bindgen(#[from] bindgen::BindgenError),

    #[error(transparent)]
    IO(#[from] std::io::Error),

    #[error(transparent)]
    Flutter(#[from] flust_build::Error),
}

struct CargoInstruction {}

impl CargoInstruction {
    fn rustc_link_lib(lib: &str) {
        println!("cargo::rustc-link-lib={lib}");
    }

    fn rerun_if_changed(path: &str) {
        println!("cargo::rerun-if-changed={path}");
    }

    fn rerun_if_env_changed(name: &str) {
        println!("cargo::rerun-if-env-changed={name}");
    }

    fn rustc_link_search(path: &str) {
        println!("cargo::rustc-link-search={path}");
    }

    fn warning(msg: &str) {
        println!("cargo::warning={msg}");
    }
}

struct BindingsBuilder {}

impl BindingsBuilder {
    fn generate<P: AsRef<Path>>(filename: P) -> Result<(), BuildError> {
        let bindings = bindgen::Builder::default()
            .header("embedder.h")
            .default_enum_style(EnumVariation::Rust {
                non_exhaustive: false,
            })
            // These are combined with `|`, so a value is not always one of
            // the variants. A Rust enum can not hold such a value.
            .bitfield_enum("FlutterAccessibilityFeature")
            .bitfield_enum("FlutterSemanticsAction")
            .bitfield_enum("FlutterSemanticsFlag")
            .clang_args(Self::clang_args())
            .generate()?;

        let out_path = PathBuf::from(std::env::var("OUT_DIR").unwrap());
        bindings.write_to_file(out_path.join(filename))?;

        Ok(())
    }

    fn clang_args() -> Vec<String> {
        let target = std::env::var("TARGET").expect("TARGET is not set");
        let mut args: Vec<String> = Vec::new();

        // This adds the sysroot specific to the android NDK
        if target.contains("android") {
            let ndk_home = std::env::var("NDK_HOME").expect("NDK_HOME is not set");
            let sysroot = PathBuf::from(ndk_home).join("sysroot");
            args.push("--sysroot".into());
            args.push(sysroot.to_str().unwrap().to_string());
        }

        // This adds the sysroot specific to the apple SDK for clang.
        if let Some(sdk_path) = Self::sdk_path(&target) {
            args.push("-isysroot".into());
            args.push(sdk_path);
        }

        args.push(format!("--target={target}"));

        args
    }

    fn sdk_path(target: &str) -> Option<String> {
        use std::process::Command;

        let sdk = if target.contains("apple-darwin") {
            "macosx"
        } else if target == "x86_64-apple-ios" || target == "i386-apple-ios" {
            "iphonesimulator"
        } else if target == "aarch64-apple-ios" || target == "armv7-apple-ios" {
            "iphoneos"
        } else {
            return None;
        };

        let output = Command::new("xcrun")
            .args(["--sdk", sdk, "--show-sdk-path"])
            .output()
            .expect("xcrun command failed")
            .stdout;
        let prefix_str = std::str::from_utf8(&output).expect("invalid output from `xcrun`");
        Some(prefix_str.trim_end().to_string())
    }
}
