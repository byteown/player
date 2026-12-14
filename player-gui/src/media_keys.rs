//! Windows system media controls. Commands are delivered only to the
//! subscribing main window. State always comes from a playback snapshot.
use std::sync::Mutex;
use tauri::{State, WebviewWindow, ipc::Channel};
use windows::{
    Foundation::TypedEventHandler,
    Media::{
        MediaPlaybackStatus as Status, MediaPlaybackType, SystemMediaTransportControls as Controls,
        SystemMediaTransportControlsButton as Button,
        SystemMediaTransportControlsButtonPressedEventArgs as Pressed,
    },
    Win32::System::WinRT::ISystemMediaTransportControlsInterop,
    core::{HSTRING, Result as WinResult, factory},
};

struct Subscription {
    controls: Controls,
    handler: i64,
}
impl Drop for Subscription {
    fn drop(&mut self) {
        let _ = self.controls.RemoveButtonPressed(self.handler);
        let _ = self.controls.SetIsEnabled(false);
    }
}
#[derive(Default)]
pub struct MediaKeys(Mutex<Option<Subscription>>);

fn action(button: Button) -> Option<&'static str> {
    match button {
        Button::Play => Some("play"),
        Button::Pause => Some("pause"),
        Button::Previous => Some("previous"),
        Button::Next => Some("next"),
        Button::Stop => Some("close"),
        _ => None,
    }
}

#[tauri::command]
pub fn subscribe_media(
    window: WebviewWindow,
    keys: State<'_, MediaKeys>,
    events: Channel<&'static str>,
) -> bool {
    if window.label() != "main" {
        return false;
    }
    let Ok(mut target) = keys.0.lock() else {
        return false;
    };
    target.take();
    let Some(hwnd) = window.hwnd().ok() else {
        return false;
    };
    let subscribe = || -> WinResult<Subscription> {
        let interop = factory::<Controls, ISystemMediaTransportControlsInterop>()?;
        // SAFETY: hwnd belongs to this live Tauri window and the COM call does
        // not retain a borrowed pointer to Rust data.
        let controls: Controls = unsafe { interop.GetForWindow(hwnd)? };
        controls.SetIsEnabled(false)?;
        controls.SetIsStopEnabled(true)?;
        let handler = controls.ButtonPressed(&TypedEventHandler::<Controls, Pressed>::new(
            move |_, args| {
                if let Some(args) = args.as_ref()
                    && let Some(command) = action(args.Button()?)
                {
                    let _ = events.send(command);
                }
                Ok(())
            },
        ))?;
        Ok(Subscription { controls, handler })
    };
    *target = subscribe().ok();
    target.is_some()
}

#[tauri::command]
pub fn update_media(
    keys: State<'_, MediaKeys>,
    title: String,
    status: String,
    previous: bool,
    next: bool,
) -> bool {
    let Ok(subscription) = keys.0.lock() else {
        return false;
    };
    let Some(sub) = subscription.as_ref() else {
        return false;
    };
    publish(&sub.controls, &title, &status, previous, next).is_ok()
}

fn publish(
    controls: &Controls,
    title: &str,
    state: &str,
    previous: bool,
    next: bool,
) -> WinResult<()> {
    if title.is_empty() || title.len() > 4096 || state == "idle" {
        controls.SetPlaybackStatus(Status::Closed)?;
        return controls.SetIsEnabled(false);
    }
    let status = match state {
        "playing" => Status::Playing,
        "paused" => Status::Paused,
        "loading" | "buffering" => Status::Changing,
        _ => Status::Stopped,
    };
    let updater = controls.DisplayUpdater()?;
    updater.SetType(MediaPlaybackType::Music)?;
    updater.MusicProperties()?.SetTitle(&HSTRING::from(title))?;
    updater.Update()?;
    controls.SetIsPlayEnabled(status == Status::Paused)?;
    controls.SetIsPauseEnabled(status == Status::Playing)?;
    controls.SetIsNextEnabled(next)?;
    controls.SetIsPreviousEnabled(previous)?;
    controls.SetPlaybackStatus(status)?;
    controls.SetIsEnabled(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn translates_only_supported_transport_buttons() {
        assert_eq!(action(Button::Play), Some("play"));
        assert_eq!(action(Button::Pause), Some("pause"));
        assert_eq!(action(Button::Next), Some("next"));
        assert_eq!(action(Button::Previous), Some("previous"));
        assert_eq!(action(Button::Stop), Some("close"));
        assert!(action(Button::FastForward).is_none());
    }
}
