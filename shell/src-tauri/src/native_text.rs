//! The chat's text, through macOS itself: copy onto the system clipboard,
//! read aloud with the System Voice, and dictate with the system's Dictation.
//!
//! Every command is synchronous so it runs on the main thread, where AppKit
//! lives. Each one answers `false` where the system cannot do it (another OS,
//! no voice, no Dictation) and the page then uses the web engine's own version
//! or hides the control.

/// Put an answer on the clipboard in two forms, as a Mac app does: rich text
/// for Mail, Notes and Pages, and plain text for everything else.
#[tauri::command]
pub fn copy_text(text: String, html: Option<String>) -> bool {
    #[cfg(target_os = "macos")]
    return mac::write_to(
        &objc2_app_kit::NSPasteboard::generalPasteboard(),
        &text,
        html.as_deref(),
    );
    #[cfg(not(target_os = "macos"))]
    {
        let _unused = (text, html);
        false
    }
}

/// Start reading `text` aloud, replacing anything being read. `lang` is the
/// two-letter language the text is in.
#[tauri::command]
pub fn speak(text: String, lang: String) -> bool {
    #[cfg(target_os = "macos")]
    return mac::speak(&text, &lang);
    #[cfg(not(target_os = "macos"))]
    {
        let _unused = (text, lang);
        false
    }
}

/// Whether the app is reading aloud now. The page polls this while it shows
/// the Stop button.
#[tauri::command]
pub fn is_speaking() -> bool {
    #[cfg(target_os = "macos")]
    return mac::is_speaking();
    #[cfg(not(target_os = "macos"))]
    false
}

#[tauri::command]
pub fn stop_speaking() {
    #[cfg(target_os = "macos")]
    mac::stop_speaking();
}

/// The system's Dictation, through the "Start Dictation…" item AppKit puts in
/// the app's own Edit menu. `start: false` only asks whether it is there.
/// macOS does the listening, so the app needs no microphone permission.
#[tauri::command]
pub fn dictation(start: bool) -> bool {
    #[cfg(target_os = "macos")]
    return mac::dictation(start);
    #[cfg(not(target_os = "macos"))]
    {
        let _unused = start;
        false
    }
}

/// The voice to read `lang` with: `None` keeps the System Voice the user chose
/// in System Settings, which is right whenever it speaks that language. For
/// another language: that language's own voice, the main region's before the
/// others, the best installed quality first. The novelty voices are skipped.
#[cfg(any(target_os = "macos", test))]
fn voice_for<'a>(system_locale: Option<&str>, voices: &'a [String], lang: &str) -> Option<&'a str> {
    const QUALITY: [&str; 4] = ["premium", "enhanced", "compact", "super-compact"];
    if system_locale.is_none_or(|locale| locale.starts_with(lang)) {
        return None;
    }
    let region = if lang == "en" {
        "US".to_owned()
    } else {
        lang.to_uppercase()
    };
    voices
        .iter()
        .filter_map(|voice| {
            let mut parts = voice.strip_prefix("com.apple.voice.")?.split('.');
            let quality = parts.next()?;
            let (voice_lang, voice_region) = parts.next()?.split_once('-')?;
            (voice_lang == lang).then(|| {
                let rank = QUALITY.iter().position(|q| *q == quality);
                (
                    (voice_region != region, rank.unwrap_or(QUALITY.len())),
                    voice,
                )
            })
        })
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, voice)| voice.as_str())
}

#[cfg(target_os = "macos")]
// `NSSpeechSynthesizer` is the API that follows the System Voice setting. Its
// AVFoundation successor would be one more crate for the same voices.
#[expect(deprecated, reason = "it follows the user's System Voice")]
mod mac {
    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2_app_kit::{NSApplication, NSPasteboard, NSSpeechSynthesizer};
    use objc2_foundation::NSString;
    use std::cell::OnceCell;

    thread_local! {
        /// One voice for the app: a second answer replaces the first.
        static SPEAKER: OnceCell<Retained<NSSpeechSynthesizer>> = const { OnceCell::new() };
    }

    pub(super) fn write_to(board: &NSPasteboard, text: &str, html: Option<&str>) -> bool {
        board.clearContents();
        let put = |value: &str, uti: &str| {
            board.setString_forType(&NSString::from_str(value), &NSString::from_str(uti))
        };
        html.is_none_or(|html| put(html, "public.html")) && put(text, "public.utf8-plain-text")
    }

    fn system_locale() -> Option<String> {
        let attributes =
            NSSpeechSynthesizer::attributesForVoice(&NSSpeechSynthesizer::defaultVoice());
        attributes
            .objectForKey(&NSString::from_str("VoiceLocaleIdentifier"))?
            .downcast::<NSString>()
            .ok()
            .map(|locale| locale.to_string())
    }

    pub(super) fn speak(text: &str, lang: &str) -> bool {
        let voices: Vec<String> = NSSpeechSynthesizer::availableVoices()
            .iter()
            .map(|voice| voice.to_string())
            .collect();
        let voice =
            super::voice_for(system_locale().as_deref(), &voices, lang).map(NSString::from_str);
        SPEAKER.with(|speaker| {
            let speaker = speaker.get_or_init(NSSpeechSynthesizer::new);
            speaker.stopSpeaking();
            speaker.setVoice(voice.as_deref());
            speaker.startSpeakingString(&NSString::from_str(text))
        })
    }

    pub(super) fn is_speaking() -> bool {
        SPEAKER.with(|speaker| speaker.get().is_some_and(|s| s.isSpeaking()))
    }

    pub(super) fn stop_speaking() {
        SPEAKER.with(|speaker| {
            if let Some(speaker) = speaker.get() {
                speaker.stopSpeaking();
            }
        });
    }

    pub(super) fn dictation(start: bool) -> bool {
        let Some(menu) = MainThreadMarker::new()
            .and_then(|main| NSApplication::sharedApplication(main).mainMenu())
        else {
            return false;
        };
        for title in menu.itemArray() {
            let Some(submenu) = title.submenu() else {
                continue;
            };
            for index in 0..submenu.numberOfItems() {
                let action = submenu.itemAtIndex(index).and_then(|item| item.action());
                if action.is_some_and(|a| a.name() == c"startDictation:") {
                    if start {
                        submenu.performActionForItemAtIndex(index);
                    }
                    return true;
                }
            }
        }
        false
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// On a private pasteboard, so a test run leaves the user's own alone.
        #[test]
        fn an_answer_is_copied_as_rich_and_as_plain_text() {
            let board = NSPasteboard::pasteboardWithUniqueName();
            let read = |uti: &str| {
                board
                    .stringForType(&NSString::from_str(uti))
                    .map(|s| s.to_string())
            };
            assert!(write_to(&board, "**Café**", Some("<b>Café</b>")));
            assert_eq!(read("public.html").as_deref(), Some("<b>Café</b>"));
            assert_eq!(read("public.utf8-plain-text").as_deref(), Some("**Café**"));
            assert!(write_to(&board, "plain", None));
            assert_eq!(read("public.html"), None, "the previous copy is gone");
        }

        #[test]
        fn the_system_voice_names_its_locale() {
            assert!(system_locale().is_some_and(|locale| locale.len() >= 2));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::voice_for;

    #[test]
    fn the_system_voice_reads_its_own_language_and_others_get_their_own() {
        let voices: Vec<String> = [
            "com.apple.eloquence.de-DE.Eddy",
            "com.apple.voice.compact.nl-BE.Ellen",
            "com.apple.voice.compact.nl-NL.Xander",
            "com.apple.voice.premium.fr-CA.Amelie",
            "com.apple.voice.compact.fr-FR.Thomas",
            "com.apple.voice.enhanced.fr-FR.Aurelie",
            "com.apple.voice.compact.en-GB.Daniel",
            "com.apple.voice.compact.en-US.Samantha",
        ]
        .map(str::to_owned)
        .to_vec();
        let pick = |system, lang| voice_for(system, &voices, lang);
        assert_eq!(pick(Some("en_US"), "en"), None, "the user's choice stands");
        assert_eq!(pick(None, "nl"), None, "an unknown system voice stands too");
        assert_eq!(
            pick(Some("en-US"), "nl"),
            Some("com.apple.voice.compact.nl-NL.Xander")
        );
        assert_eq!(
            pick(Some("en-US"), "fr"),
            Some("com.apple.voice.enhanced.fr-FR.Aurelie")
        );
        assert_eq!(
            pick(Some("nl-NL"), "en"),
            Some("com.apple.voice.compact.en-US.Samantha")
        );
        assert_eq!(pick(Some("en-US"), "de"), None, "no novelty voice");
    }
}
