//! Import of Equalizer APO configuration text, the format AutoEQ publishes as
//! `ParametricEQ.txt` for thousands of headphones:
//!
//! ```text
//! Preamp: -6.4 dB
//! Filter 1: ON LSC Fc 105 Hz Gain 5.6 dB Q 0.70
//! Filter 2: ON PK Fc 2400 Hz Gain -3.1 dB Q 1.41
//! Filter 3: ON HSC Fc 10000 Hz Gain -2.0 dB Q 0.70
//! ```
//!
//! Only the parametric subset maps onto Mixey's EQ. Anything else (channel selection, includes,
//! graphic EQ, convolution, unsupported filter types) is skipped and reported in
//! [`ApoImport::warnings`], so the user knows the result is not identical.

use mixey_dsp::{EqBand, EqSettings, FilterKind, MAX_BANDS};

const BUTTERWORTH_Q: f32 = std::f32::consts::FRAC_1_SQRT_2;

#[derive(Debug, Clone, PartialEq)]
pub struct ApoImport {
    pub settings: EqSettings,
    /// One line per thing that could not be imported exactly.
    pub warnings: Vec<String>,
}

/// Parses Equalizer APO / AutoEQ text. Never fails: problems become warnings.
pub fn parse_apo(text: &str) -> ApoImport {
    let mut settings = EqSettings::default();
    let mut warnings = Vec::new();
    let mut preamp_seen = false;

    for (number, raw) in text.lines().enumerate() {
        let line_no = number + 1;
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let Some((directive, rest)) = line.split_once(':') else {
            warnings.push(format!("line {line_no}: not understood: {line}"));
            continue;
        };
        let directive = directive.trim();
        let name = directive
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        match name.as_str() {
            "preamp" => match parse_db(rest) {
                Some(db) => {
                    if preamp_seen {
                        warnings.push(format!("line {line_no}: second preamp added to the first"));
                    }
                    settings.preamp_db += db;
                    preamp_seen = true;
                }
                None => warnings.push(format!("line {line_no}: bad preamp value: {line}")),
            },
            "filter" => match parse_filter(rest) {
                Ok(Some(band)) => {
                    if settings.bands.len() == MAX_BANDS {
                        warnings.push(format!(
                            "line {line_no}: more than {MAX_BANDS} filters; this one was dropped"
                        ));
                    } else {
                        settings.bands.push(band);
                    }
                }
                Ok(None) => {}
                Err(why) => warnings.push(format!("line {line_no}: {why}")),
            },
            "device" => {}
            "channel" => warnings.push(format!(
                "line {line_no}: per-channel sections are not supported; all filters apply to both sides"
            )),
            other => warnings.push(format!(
                "line {line_no}: \"{other}\" is not supported and was skipped"
            )),
        }
    }
    ApoImport { settings, warnings }
}

fn parse_number(token: &str) -> Option<f32> {
    let value: f32 = token.trim().replace(',', ".").parse().ok()?;
    value.is_finite().then_some(value)
}

fn parse_db(rest: &str) -> Option<f32> {
    let token = rest.split_whitespace().next()?;
    parse_number(token.trim_end_matches("dB"))
}

/// Q for a bandwidth given in octaves.
fn q_from_octaves(octaves: f32) -> f32 {
    let two_n = 2f32.powf(octaves);
    two_n.sqrt() / (two_n - 1.0)
}

/// `Ok(None)` for a filter that is switched off.
fn parse_filter(rest: &str) -> Result<Option<EqBand>, String> {
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    let mut i = 0;
    let state = tokens.first().ok_or("empty filter line")?;
    let enabled = match state.to_ascii_uppercase().as_str() {
        "ON" => true,
        "OFF" => false,
        _ => return Err(format!("filter must start with ON or OFF, found {state:?}")),
    };
    i += 1;
    let type_token = tokens
        .get(i)
        .ok_or("filter has no type")?
        .to_ascii_uppercase();
    i += 1;
    let (kind, default_q) = match type_token.as_str() {
        "PK" | "PEQ" => (FilterKind::Peaking, None),
        "LS" | "LSC" => (FilterKind::LowShelf, Some(BUTTERWORTH_Q)),
        "HS" | "HSC" => (FilterKind::HighShelf, Some(BUTTERWORTH_Q)),
        "LP" | "LPQ" => (FilterKind::LowPass, Some(BUTTERWORTH_Q)),
        "HP" | "HPQ" => (FilterKind::HighPass, Some(BUTTERWORTH_Q)),
        "NO" => (FilterKind::Notch, Some(10.0)),
        "BP" => (FilterKind::BandPass, Some(BUTTERWORTH_Q)),
        other => return Err(format!("filter type {other} is not supported")),
    };

    let mut freq = None;
    let mut gain = None;
    let mut q = None;
    while i < tokens.len() {
        let key = tokens[i].to_ascii_lowercase();
        let value = tokens.get(i + 1).and_then(|t| parse_number(t));
        match key.as_str() {
            "fc" => freq = value,
            "gain" => gain = value,
            "q" => q = value,
            "bw" => {
                // "BW Oct 1.0"
                if tokens
                    .get(i + 1)
                    .is_some_and(|t| t.eq_ignore_ascii_case("oct"))
                {
                    q = tokens
                        .get(i + 2)
                        .and_then(|t| parse_number(t))
                        .map(q_from_octaves);
                    i += 1;
                } else {
                    return Err("bandwidth must be given in octaves (BW Oct n)".into());
                }
            }
            // Units and slope markers such as "Hz", "dB", "6dB", "12dB".
            _ => {
                i += 1;
                continue;
            }
        }
        i += 2;
    }

    let freq = freq.ok_or("filter has no frequency (Fc)")?;
    if kind.uses_gain() && gain.is_none() {
        return Err(format!("{type_token} filter has no gain"));
    }
    let q = q
        .or(default_q)
        .ok_or_else(|| format!("{type_token} filter has no Q"))?;
    if !enabled {
        return Ok(None);
    }
    Ok(Some(EqBand::new(kind, freq, q, gain.unwrap_or(0.0))))
}

#[cfg(test)]
mod tests {
    use super::*;

    const AUTOEQ: &str = "\
Preamp: -6.4 dB
Filter 1: ON LSC Fc 105 Hz Gain 5.6 dB Q 0.70
Filter 2: ON PK Fc 2400 Hz Gain -3.1 dB Q 1.41
Filter 3: ON HSC Fc 10000 Hz Gain -2.0 dB Q 0.70
Filter 4: OFF PK Fc 50 Hz Gain 9 dB Q 1
";

    #[test]
    fn parses_an_autoeq_file() {
        let import = parse_apo(AUTOEQ);
        assert!(import.warnings.is_empty(), "{:?}", import.warnings);
        assert_eq!(import.settings.preamp_db, -6.4);
        assert_eq!(
            import.settings.bands,
            vec![
                EqBand::new(FilterKind::LowShelf, 105.0, 0.70, 5.6),
                EqBand::new(FilterKind::Peaking, 2400.0, 1.41, -3.1),
                EqBand::new(FilterKind::HighShelf, 10000.0, 0.70, -2.0),
            ]
        );
    }

    #[test]
    fn handles_apo_variants() {
        let import = parse_apo(
            "# comment\n\
             Device: Headphones\n\
             Filter: ON PK Fc 1000 Hz Gain 3 dB BW Oct 1.0\n\
             Filter: ON HP Fc 80 Hz\n\
             Filter: ON NO Fc 50 Hz\n\
             Filter: ON LS 12dB Fc 200 Hz Gain -4 dB\n",
        );
        assert!(import.warnings.is_empty(), "{:?}", import.warnings);
        let bands = &import.settings.bands;
        assert_eq!(bands.len(), 4);
        // One octave of bandwidth is Q = 1.414.
        assert!((bands[0].q - std::f32::consts::SQRT_2).abs() < 1e-3);
        assert_eq!(bands[1].kind, FilterKind::HighPass);
        assert_eq!(bands[1].q, BUTTERWORTH_Q);
        assert_eq!(bands[2].kind, FilterKind::Notch);
        assert_eq!(bands[3].kind, FilterKind::LowShelf);
        assert_eq!(bands[3].gain_db, -4.0);
    }

    #[test]
    fn reports_what_it_cannot_import() {
        let import = parse_apo(
            "Channel: L\n\
             GraphicEQ: 20 0; 40 1\n\
             Filter: ON AP Fc 100 Hz\n\
             Filter: ON PK Fc 100 Hz Q 1\n\
             Filter: ON PK Gain 3 dB Q 1\n\
             garbage\n",
        );
        assert_eq!(import.settings.bands.len(), 0);
        assert_eq!(import.warnings.len(), 6, "{:?}", import.warnings);
        assert!(import.warnings[2].contains("AP"));
    }

    #[test]
    fn drops_filters_past_the_band_limit() {
        let text: String = (0..MAX_BANDS + 2)
            .map(|i| format!("Filter: ON PK Fc {} Hz Gain 1 dB Q 1\n", 100 + i))
            .collect();
        let import = parse_apo(&text);
        assert_eq!(import.settings.bands.len(), MAX_BANDS);
        assert_eq!(import.warnings.len(), 2);
    }
}
