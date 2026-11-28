//! Recognising third-party virtual audio cables by device name.

/// A virtual audio cable product Mixey can use as a channel until its own driver is installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CableKind {
    /// VB-Audio Virtual Cable, including the A/B/C/D add-ons ("CABLE Input", "CABLE-A Output").
    VbCable,
    /// VB-Audio Voicemeeter's virtual inputs and outputs.
    Voicemeeter,
    /// Muzychenko's Virtual Audio Cable ("Line 1 (Virtual Audio Cable)").
    VirtualAudioCable,
}

impl CableKind {
    /// Recognises a cable from a device's friendly name, e.g.
    /// `"CABLE Output (VB-Audio Virtual Cable)"`.
    pub fn detect(device_name: &str) -> Option<Self> {
        let name = device_name.to_lowercase();
        if name.contains("voicemeeter") {
            Some(Self::Voicemeeter)
        } else if name.contains("vb-audio virtual cable")
            || name.contains("vb-audio cable")
            || name.starts_with("cable input")
            || name.starts_with("cable output")
            || name.starts_with("cable-")
        {
            Some(Self::VbCable)
        } else if name.contains("virtual audio cable") {
            Some(Self::VirtualAudioCable)
        } else {
            None
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::VbCable => "VB-Cable",
            Self::Voicemeeter => "Voicemeeter",
            Self::VirtualAudioCable => "Virtual Audio Cable",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_known_cables() {
        let cases = [
            (
                "CABLE Input (VB-Audio Virtual Cable)",
                Some(CableKind::VbCable),
            ),
            (
                "CABLE Output (VB-Audio Virtual Cable)",
                Some(CableKind::VbCable),
            ),
            ("CABLE-A Input (VB-Audio Cable A)", Some(CableKind::VbCable)),
            (
                "Voicemeeter Input (VB-Audio Voicemeeter VAIO)",
                Some(CableKind::Voicemeeter),
            ),
            (
                "Line 1 (Virtual Audio Cable)",
                Some(CableKind::VirtualAudioCable),
            ),
            ("Speakers (Realtek(R) Audio)", None),
            ("Headset Earphone (USB Gaming Headset)", None),
        ];
        for (name, expected) in cases {
            assert_eq!(CableKind::detect(name), expected, "{name}");
        }
    }
}
