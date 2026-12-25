//! A plugin that is not one of Flust's, made the way one is for a library
//! that has to be asked for news again and again: it does that on a thread,
//! and calls Dart from there.

use std::{
    sync::{Arc, OnceLock},
    thread,
    time::Duration,
};

use flust_engine::{
    channel::{MethodCall, MethodCallHandler, MethodChannel, MethodChannelSender},
    codec::STANDARD_CODEC,
    plugins::Plugin,
    FlutterEngine,
};

pub struct ProbePlugin;

/// Starts the thread when Dart says that it listens. The channel owns its
/// handler, so what sends on the channel is only there after it.
struct Handler {
    sender: Arc<OnceLock<MethodChannelSender>>,
}

impl Plugin for ProbePlugin {
    fn plugin_name() -> &'static str {
        module_path!()
    }

    fn init(&mut self, engine: &FlutterEngine) {
        let sender = Arc::new(OnceLock::new());
        let handler = Handler {
            sender: sender.clone(),
        };
        let channel = MethodChannel::new("flust-e2e/plugin", handler, &STANDARD_CODEC);
        if let Some(channel) = engine.register_channel(channel).upgrade() {
            let _ = sender.set(channel.sender());
        }
    }
}

impl MethodCallHandler for Handler {
    fn on_method_call(&mut self, call: MethodCall) {
        if call.method() != "start" {
            return call.not_implemented();
        }
        if let Some(sender) = self.sender.get().cloned() {
            thread::spawn(move || {
                for tick in 1..=3 {
                    thread::sleep(Duration::from_millis(100));
                    sender.invoke_method("tick", tick);
                }
            });
        }
        call.success_empty();
    }
}
