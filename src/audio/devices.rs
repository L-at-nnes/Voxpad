use crate::models::Output;
use cpal::traits::{DeviceTrait, HostTrait};

/// Enumerates playback devices, mirrors `Audio::getAudioDevices` — simple device-list model
/// (no per-application stream routing) used identically on Windows and Linux per the scope
/// decision: a virtual-cable-like device (e.g. "CABLE Input") just shows up as another entry
/// the user can pick as a second output.
pub fn list_output_devices() -> Vec<Output> {
    let host = cpal::default_host();
    let default_name = host
        .default_output_device()
        .and_then(|d| device_name(&d))
        .unwrap_or_default();

    let mut devices: Vec<Output> = host
        .output_devices()
        .map(|iter| {
            iter.filter_map(|d| {
                let name = device_name(&d)?;
                Some(Output {
                    is_default: name == default_name,
                    application: String::new(),
                    app_icon: None,
                    name,
                })
            })
            .collect()
        })
        .unwrap_or_default();

    // Surface VB-Cable-like virtual devices first, matching the old backend's ordering
    // (`Audio::getAudioDevices` moves any "VB-Audio" device to the front of the list).
    if let Some(pos) = devices
        .iter()
        .position(|d| d.name.contains("VB-Audio") || d.name.contains("CABLE"))
    {
        let dev = devices.remove(pos);
        devices.insert(0, dev);
    }

    devices
}

/// cpal 0.18 dropped `DeviceTrait::name`; the name now lives in the device description.
pub fn device_name(device: &cpal::Device) -> Option<String> {
    device.description().ok().map(|d| d.name().to_string())
}

pub fn find_output_device(name: &str) -> Option<cpal::Device> {
    let host = cpal::default_host();
    host.output_devices()
        .ok()?
        .find(|d| device_name(d).as_deref() == Some(name))
}

/// The extra outputs to feed: the ones the user picked, once each, minus the local device
/// itself, which would play every sound twice on the same hardware.
pub fn remote_targets<'a>(local: Option<&str>, wanted: &'a [String]) -> Vec<&'a str> {
    let mut targets: Vec<&str> = Vec::new();
    for name in wanted {
        if local == Some(name.as_str()) {
            log::warn!(
                "the output {name} is the default device, not playing the sound twice on it"
            );
        } else if !targets.contains(&name.as_str()) {
            targets.push(name);
        }
    }
    targets
}

pub fn default_output_device() -> Option<cpal::Device> {
    cpal::default_host().default_output_device()
}

#[cfg(test)]
mod tests {
    use super::remote_targets;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_local_device_is_never_an_extra_output() {
        let wanted = names(&["Speakers", "CABLE", "Headset"]);
        assert_eq!(
            remote_targets(Some("Speakers"), &wanted),
            vec!["CABLE", "Headset"]
        );
        assert_eq!(
            remote_targets(None, &wanted),
            vec!["Speakers", "CABLE", "Headset"]
        );
    }

    #[test]
    fn an_output_listed_twice_is_fed_once() {
        let wanted = names(&["CABLE", "CABLE"]);
        assert_eq!(remote_targets(Some("Speakers"), &wanted), vec!["CABLE"]);
        assert!(remote_targets(Some("Speakers"), &[]).is_empty());
    }
}
