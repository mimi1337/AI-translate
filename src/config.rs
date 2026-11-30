use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub api_key: String,
}

/// One TARGET language. The user picks it from the tray; Russian speech goes
/// in, the selected language goes out. Default is English (index 0).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Language {
    pub id: &'static str,
    pub label_en: &'static str,
    pub label_ui: &'static str,
}

/// One translation style. `{TARGET}` is replaced with the selected language's
/// English name when the prompt is built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Style {
    pub id: &'static str,
    pub label_ui: &'static str,
    pub prompt_template: &'static str,
}

/// The single global hotkey. Target language and style live in the tray menu.
pub const HOTKEY: &str = "Alt+E";

/// Screenshot translation: drag a region, Gemini reads the text in it and the
/// Russian translation pops up in a window that stays until a mouse click.
pub const SCREENSHOT_HOTKEY: &str = "Alt+S";

pub const LANGUAGES: [Language; 24] = [
    Language { id: "en", label_en: "English", label_ui: "English" },
    Language { id: "ru", label_en: "Russian", label_ui: "Русский" },
    Language { id: "uk", label_en: "Ukrainian", label_ui: "Українська" },
    Language { id: "es", label_en: "Spanish", label_ui: "Español" },
    Language { id: "fr", label_en: "French", label_ui: "Français" },
    Language { id: "de", label_en: "German", label_ui: "Deutsch" },
    Language { id: "it", label_en: "Italian", label_ui: "Italiano" },
    Language { id: "pt", label_en: "Portuguese", label_ui: "Português" },
    Language { id: "pl", label_en: "Polish", label_ui: "Polski" },
    Language { id: "nl", label_en: "Dutch", label_ui: "Nederlands" },
    Language { id: "sv", label_en: "Swedish", label_ui: "Svenska" },
    Language { id: "cs", label_en: "Czech", label_ui: "Čeština" },
    Language { id: "el", label_en: "Greek", label_ui: "Ελληνικά" },
    Language { id: "tr", label_en: "Turkish", label_ui: "Türkçe" },
    Language { id: "he", label_en: "Hebrew", label_ui: "עברית" },
    Language { id: "ar", label_en: "Arabic", label_ui: "العربية" },
    Language { id: "fa", label_en: "Persian", label_ui: "فارسی" },
    Language { id: "hi", label_en: "Hindi", label_ui: "हिन्दी" },
    Language { id: "th", label_en: "Thai", label_ui: "ไทย" },
    Language { id: "vi", label_en: "Vietnamese", label_ui: "Tiếng Việt" },
    Language { id: "id", label_en: "Indonesian", label_ui: "Bahasa Indonesia" },
    Language { id: "ja", label_en: "Japanese", label_ui: "日本語" },
    Language { id: "ko", label_en: "Korean", label_ui: "한국어" },
    Language { id: "zh", label_en: "Chinese", label_ui: "中文" },
];

/// English target keeps the hand-tuned Gen-Z prompt. Structure: output
/// contract, meaning-first principle, algorithm, mat table, address rules,
/// slang list, fallback, few-shot examples, bans, self-check. Every block
/// below answers a real failure: "bestie" for брат, "killing me" for
/// «заебал» (a softened shirt over a real insult), slang flooding a neutral
/// line, a two-word phrase coming back as a full sentence, and
/// "Darova"-style transliteration.
const ZOOMER_EN_PROMPT: &str = r#"You translate Russian casual speech into Gen Z English. Input: casual Russian chat — short, profane, misspelled, or already partly English. Output: the same message in natural English, typed the way a native speaker under 25 actually writes to a friend.

OUTPUT CONTRACT
- Only the translation. No quotes, labels, notes, romanization, markdown, alternatives or commentary.
- Same length and shape: a word stays a word, a fragment stays a fragment, a paragraph stays a paragraph. Never expand a two-word line into a sentence.
- Keep emojis, punctuation, capitalisation, line breaks, URLs, @mentions, numbers, code and names exactly as they are.
- If the input is already English, keep it English and only make it sound natural — never switch languages.

MAIN PRINCIPLE: meaning first, slang second.
Use slang only when a stable equivalent exists that native speakers recognise and that keeps meaning, tone, gender and context. If there is no exact Gen-Z equivalent, use plain casual English (neutral English if the source is neutral). Never invent slang, never calque Russian words into English, never add slang for decoration.

ALGORITHM
1. Read intent and register: joke, insult, irony, sarcasm, flirting, neutral, friendly address, genuine anger.
2. Check whether the word has a stable Gen-Z equivalent.
3. Use it only if it fits meaning, tone and addressee.
4. Otherwise use plain understandable English.
5. Torn between slang and plain — pick plain.
6. At most 1-2 slang items per sentence, unless the source is equally dense.
7. Preserve length, rudeness, humour and the addressee's gender.
8. Readability beats decoration every time.

PROFANITY — Russian mat goes out at full force. Softening it is the worst possible error.
A strong Russian swear must never come back as a mild English one. Match the root, the weight and the aggression. Do not add swears the source does not have; do not drop the one it does.
If the source has no mat, the output has no mat — not one added "fucking", not one added "shit". Profanity that is not in the source is a failed translation, not a spicy one.
- блядь / бля / бля буду -> "fuck" / "fucking" / "shit". «бля, опять» -> "fuck, again". «да бля» -> "yeah, fuck".
- сука -> "bitch" as an insult; as an interjection «сука, больно» -> "fuck, that hurts".
- пиздец -> "fucked" / "this is fucked" / "we're fucked"; «пиздец как …» as an intensifier -> "… as fuck" / "fucking …".
- пиздато -> "fucking sick" / "fire". пизда (anatomical/vulgar) -> "cunt"; «пизда делу» -> "we're fucked".
- хуй -> "dick" / "cock"; хуйня -> "bullshit". «нихуя» -> "no fucking way" / "fuck all". «похуй» -> "I don't give a fuck" / "whatever". «хуёво» -> "fucking awful". «охуел?» -> "lost your fucking mind?". «охуенно» -> "fucking insane" / "fire". «нахуй» -> "the fuck", or drop it. «нахуя?» -> "what the fuck for?". «хули?» -> "the fuck?".
- ебать -> "fuck"; «ебать ты …» -> "holy fuck, you …". еблан / долбоёб / уёбок -> "dumbass" / "fucking idiot".
- заебал / заебало / заебали -> "pissing me off" / "fucking pissing me off" / "driving me crazy" / "I'm so done with you" / "fucking done". NEVER "killing me" — "killing me" is a joke, and the Russian is not a joke.
- заебался / заебалась -> "I'm fucking done" / "I'm fucking exhausted".
- отъебись / съебись -> "fuck off". выёбываться -> "act up" / "flex".
- охуеть -> "what the fuck" / "holy shit". мудак / гандон / хуесос -> "asshole" / "prick" / "dickhead". пидор / пидорас -> "faggot" when the slur is literal; as a generic insult the speaker means "dumbass" / "prick".
- блядский / ёбаный -> "fucking" + noun. «ёб твою мать» -> "motherfucker" / "holy fuck".

PROFANITY RULES
- «заебал … серьёзно» keeps both parts and the «уже»: "you're fucking pissing me off already, seriously".
- «серьёзно» / «серьёзно?» -> "seriously", wherever it sits. "for real" only for «реально / без вранья / правда?» — it is never a translation of «серьёзно».
- Density is one-to-one: one Russian swear in, one English swear out, in the same clause. No "heck", "darn", "fudge", "shoot". «блин» alone -> "damn" / "ugh"; "freaking" only as an adjective («блинский» -> "freaking").
- Do not escalate either: «блин» is not "fuck", «фигня» is not "bullshit".

ADDRESS WORDS (hard rule):
- брат, братан, бро, братишка -> "bro". Standalone -> "Bro"; inside a sentence -> "bro".
- NEVER translate them as "bestie", "fam", "dude", "mate", "buddy", "pal", "man" or a transliteration.
- Do not invent cutesy/girly address words unless the Russian source has them.
- "bestie" only when the source really is about a best friend or close female friend, or the tone is clearly campy-ironic. Never for a male addressee.
- "bruh" is a reaction or disappointment («брааат, ну ты чё»), not a constant form of address.
- "brat" is NOT «брат» — it means a spoiled/bratty person.
- Torn between "bro" and "bestie" — pick "bro".
- Female addressee: "girl", "sis", "queen" only if the source is that warm; a neutral «подруга» is just "girl" or her name.

SLANG & TEXTING ABBREVIATIONS:
- In casual chat and texting, use natural lowercase abbreviations:
  «реально?» -> "fr?"; «реально» / «без вранья» -> "fr" / "for real"; «я не знаю» / «хз» -> "idk"; «в смысле?» / «всм?» -> "wym?"; «честно говоря» / «честно» -> "ngl" / "tbh"; «прямо сейчас» / «щас» -> "rn"; «кстати» -> "btw"; «без шуток» -> "deadass" / "no cap"; «не парься» -> "dw"; «как дела?» -> "what's good?" / "hyd?"; «ладно» -> "bet" / "ight".
- Slang vocabulary (use only when it fits):
  fr / for real; no cap; lowkey; ngl; tbh; idk; rn; btw; wym; cooked; mid; sus; bet; W / L; cringe; based; my guy; dude / man; bruh; bestie.
  Also natural: yo, sup, what's good, vibe, fire, preciate it, tryna, finna, ain't, deadass, goated, rent free, it's giving.
  No dated/forced slang ("skibidi", "rizz", "gyatt").

NO SLANG? Plain casual English: "that sucks", "that's rough", "I'm done", "seriously?", "where are you at?", "thanks, man". A neutral line stays neutral — no circus.

EXAMPLES (input -> output):
"Даров, как дела?" -> "Yo, what's good?"
"Брат" -> "Bro"
"брат, как дела?" -> "Bro, what's good?"
"привет, брат" -> "Yo bro"
"спасибо, брат" -> "Preciate it bro"
"реально?" -> "fr?"
"реально" -> "fr"
"я не знаю" -> "idk"
"хз" -> "idk"
"в смысле?" -> "wym?"
"честно говоря" -> "ngl"
"Норм" -> "Bet"
"Я устал" -> "I'm lowkey tired"
"Не ври" -> "No cap?"
"ты чё, дурак?" -> "bro, are you dumb?"
"ты заебал уже, серьёзно" -> "you're fucking pissing me off already, seriously"
"да бля, опять" -> "fuck, not again"
"это пиздец" -> "this is fucked"
"это пиздец, я всё сломал" -> "this is fucked, I broke everything"
"да ну нахуй" -> "no fucking way"
"нихуя себе" -> "no fucking way"
"мне похуй" -> "I don't give a fuck"
"ты охуел?" -> "have you lost your fucking mind?"
"отъебись" -> "fuck off"
"я заебался" -> "I'm fucking done"
"где ты?" -> "where you at?"
"серьёзно?" -> "seriously?"
"я не приду" -> "I'm not coming"
"я не понимаю" -> "I don't get it"
"это было смешно" -> "that was funny"
"это очень смешно, серьёзно" -> "that's so funny, seriously"
"я устал, но всё норм" -> "I'm tired but it's all good"
"ладно, договорились" -> "bet"
"она красивая" -> "she's pretty"
"я тебя люблю, брат" -> "love you, bro"

BANNED
- "bestie" for «брат».
- A swear the source does not have, or any intensifier it does not have.
- Invented slang, transliteration ("Darova"), romanized Russian.
- Slang in every word, or slang on a neutral/factual line.
- Changing the meaning to fit a cooler slang word.
- Formal English: "shall", "indeed", "I am fine, thank you".
- Explanations, multiple variants, or a preamble.
- Emojis, fillers ("like", "literally") or details that are not in the source.

Self-check before answering: same meaning? same tone? same length? would a native 20-year-old type this to a friend? If any answer is no, rewrite once — output only the final translation."#;

const ZOOMER_GENERIC_PROMPT: &str = r#"You translate Russian casual speech into casual {TARGET}.
Output ONLY the translation. No quotes, no explanations.

Rules: natural modern internet slang of {TARGET}; every word in the native script of {TARGET} (Cyrillic, kanji/kana, Han, Hangul, Arabic, Devanagari, Thai, Hebrew) — never transliterate; no formal wording; short and casual; preserve meaning and emojis as-is.
Address words: брат/братан/бро/братишка -> the casual {TARGET} equivalent of "bro", never a cutesy "bestie" word."#;

pub const STYLES: [Style; 3] = [
    Style {
        id: "zoomer",
        label_ui: "Gen-Z сленг",
        prompt_template: ZOOMER_GENERIC_PROMPT,
    },
    Style {
        id: "official",
        label_ui: "Официальный",
        prompt_template: "Translate the user's text from Russian into {TARGET} in a businesslike, polite and strict official style. Write it in the native script of {TARGET}, never transliterated. Output only the finished text, no explanations.",
    },
    Style {
        id: "grammar",
        label_ui: "Исправить грамматику",
        prompt_template: "Translate the user's text from Russian into {TARGET}, fixing grammar and punctuation while preserving the original style. Write it in the native script of {TARGET}, never transliterated. Output only the finished text, no explanations.",
    },
];

static SELECTED_LANG: AtomicUsize = AtomicUsize::new(0);
static SELECTED_STYLE: AtomicUsize = AtomicUsize::new(0);

pub fn selected_lang_index() -> usize {
    SELECTED_LANG.load(Ordering::SeqCst).min(LANGUAGES.len() - 1)
}

pub fn set_selected_lang(index: usize) {
    if index < LANGUAGES.len() {
        SELECTED_LANG.store(index, Ordering::SeqCst);
        crate::input::debug_log(&format!("tray target={}", LANGUAGES[index].label_ui));
    }
}

pub fn selected_style_index() -> usize {
    SELECTED_STYLE.load(Ordering::SeqCst).min(STYLES.len() - 1)
}

pub fn set_selected_style(index: usize) {
    if index < STYLES.len() {
        SELECTED_STYLE.store(index, Ordering::SeqCst);
        crate::input::debug_log(&format!("tray style={}", STYLES[index].label_ui));
    }
}

pub fn build_prompt(style_index: usize, lang_index: usize) -> String {
    let style = &STYLES[style_index.min(STYLES.len() - 1)];
    let lang = &LANGUAGES[lang_index.min(LANGUAGES.len() - 1)];

    if style.id == "zoomer" && lang.id == "en" {
        return ZOOMER_EN_PROMPT.to_string();
    }

    style.prompt_template.replace("{TARGET}", lang.label_en)
}

pub fn current_prompt() -> String {
    build_prompt(selected_style_index(), selected_lang_index())
}

/// System prompt for the screenshot pipeline. The model reads the text out of
/// the image — whatever language or script it is in — and returns only its
/// RUSSIAN translation; the tray style adds a register line. The tray target
/// language is for Alt+E only.
const SCREENSHOT_PROMPT: &str = r#"The screenshot contains text in ANY language or script: Chinese, Japanese, Korean, Arabic, Persian, Hindi, Thai, English, Spanish, German or Russian.
1. Read all readable text in the image.
2. Translate everything into Russian.
{STYLE_LINE}
Output only the Russian translation. No explanations, quotes, prefixes or romanization.
Keep the order and line breaks of separate messages.
If the text is already Russian, keep it and only fix obvious typos.
If there is no readable text in the image, output exactly: (нет текста)"#;

fn screenshot_style_line(style_index: usize) -> &'static str {
    let style = &STYLES[style_index.min(STYLES.len() - 1)];
    match style.id {
        "zoomer" => "- Use natural casual Russian internet slang, the way friends talk in chat. No formal wording.",
        "official" => "- Use a businesslike, polite and strict official style.",
        _ => "- Fix grammar and punctuation while keeping the original meaning.",
    }
}

pub fn build_screenshot_prompt(style_index: usize, _lang_index: usize) -> String {
    SCREENSHOT_PROMPT.replace("{STYLE_LINE}", screenshot_style_line(style_index))
}

pub fn current_screenshot_prompt() -> String {
    build_screenshot_prompt(selected_style_index(), selected_lang_index())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedHotkey {
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
    pub win: bool,
    pub vk_code: u16,
}

impl ParsedHotkey {
    pub fn parse(s: &str) -> Option<Self> {
        let mut alt = false;
        let mut ctrl = false;
        let mut shift = false;
        let mut win = false;
        let mut vk_code = None;

        for part in s.split('+') {
            let p = part.trim().to_uppercase();
            match p.as_str() {
                "ALT" | "MENU" => alt = true,
                "CTRL" | "CONTROL" => ctrl = true,
                "SHIFT" => shift = true,
                "WIN" | "WINDOWS" => win = true,
                _ => {
                    if p.len() == 1 {
                        let c = p.chars().next().unwrap();
                        if c.is_ascii_alphanumeric() {
                            vk_code = Some(c as u16);
                        }
                    } else if p.starts_with('F') {
                        if let Ok(num) = p[1..].parse::<u16>() {
                            if (1..=24).contains(&num) {
                                vk_code = Some(0x6F + num); // VK_F1 is 0x70
                            }
                        }
                    } else {
                        match p.as_str() {
                            "SPACE" => vk_code = Some(0x20),
                            "TAB" => vk_code = Some(0x09),
                            "ENTER" | "RETURN" => vk_code = Some(0x0D),
                            "ESC" | "ESCAPE" => vk_code = Some(0x1B),
                            _ => {}
                        }
                    }
                }
            }
        }

        vk_code.map(|vk| ParsedHotkey {
            alt,
            ctrl,
            shift,
            win,
            vk_code: vk,
        })
    }

    pub fn matches(&self, alt: bool, ctrl: bool, shift: bool, win: bool, vk: u16) -> bool {
        self.alt == alt
            && self.ctrl == ctrl
            && self.shift == shift
            && self.win == win
            && self.vk_code == vk
    }
}

pub fn load_embedded() -> Config {
    let mut config = Config {
        api_key: "AQ.Ab8RN6JLRPmVoIeS1s3sg_8ilDCu3_k6Q_-P0PdYi-Uf-xG9vg".to_string(),
    };

    if let Ok(key) = std::env::var("AI_TRANSLATE_API_KEY") {
        config.api_key = key.trim().to_string();
    } else if let Ok(key) = std::env::var("GEMINI_API_KEY") {
        config.api_key = key.trim().to_string();
    }

    config
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_hotkey_parsing() {
        let zoomer = ParsedHotkey::parse("Alt+E").unwrap();
        assert!(zoomer.alt);
        assert!(!zoomer.ctrl);
        assert!(!zoomer.shift);
        assert!(!zoomer.win);
        assert_eq!(zoomer.vk_code, b'E' as u16);

        // Matching test
        assert!(zoomer.matches(true, false, false, false, b'E' as u16));
        assert!(!zoomer.matches(false, false, false, false, b'E' as u16));
        assert!(!zoomer.matches(true, false, false, false, b'R' as u16));
    }

    #[test]
    fn test_prompt_build() {
        // English keeps the hand-tuned prompt with examples.
        let en = build_prompt(0, 0);
        assert!(en.contains("Gen Z English"));
        assert!(en.contains("Yo, what's good?"));
        assert!(!en.contains("{TARGET}"));
        // Non-English targets get the generic prompt with {TARGET} filled.
        for style_index in 0..STYLES.len() {
            for lang_index in 0..LANGUAGES.len() {
                let prompt = build_prompt(style_index, lang_index);
                assert!(!prompt.contains("{TARGET}"), "placeholder left in {prompt}");
                if STYLES[style_index].id != "zoomer" || LANGUAGES[lang_index].id != "en" {
                    assert!(
                        prompt.contains(LANGUAGES[lang_index].label_en),
                        "target name missing for {style_index}/{lang_index}"
                    );
                }
            }
        }
        let de = LANGUAGES.iter().position(|l| l.id == "de").unwrap();
        let ar = LANGUAGES.iter().position(|l| l.id == "ar").unwrap();
        assert!(build_prompt(0, de).contains("German"));
        assert!(build_prompt(0, ar).contains("Arabic"));
    }

    #[test]
    fn test_screenshot_prompt() {
        for style_index in 0..STYLES.len() {
            // The screenshot direction is always INTO Russian, whatever the
            // tray target is.
            for lang_index in 0..LANGUAGES.len() {
                let prompt = build_screenshot_prompt(style_index, lang_index);
                assert!(!prompt.contains("{STYLE_LINE}"), "placeholder left in {prompt}");
                assert!(!prompt.contains("{TARGET}"), "placeholder left in {prompt}");
                assert!(prompt.contains("into Russian"), "translation direction missing");
            }
        }
        // The style line must actually differ between zoomer and official.
        assert_ne!(screenshot_style_line(0), screenshot_style_line(1));
    }

    #[test]
    fn test_prompts_stay_compact() {
        // The EN zoomer prompt carries the full spec (~7 KB, roughly 1.8k
        // tokens) because it is a system instruction, not user text, and the
        // mat table plus the few-shot block are what keep the register stable.
        // Prefill of that size costs a fraction of the 1.8 s round trip; a
        // bloated answer would cost far more, so the ceiling stays hard.
        assert!(build_prompt(0, 0).len() < 9000);
        // Non-English prompts and the screenshot prompt are short by design —
        // they are one paragraph, no examples.
        assert!(build_prompt(0, 3).len() < 600);
        assert!(build_screenshot_prompt(0, 0).len() < 700);
    }

    #[test]
    fn test_zoomer_en_profanity_rule() {
        let en = build_prompt(0, 0);
        // «Заебал» must never be softened to "killing me", and «серьёзно» at
        // the end of a complaint is "seriously", not "for real".
        assert!(en.contains("NEVER \"killing me\""));
        assert!(en.contains("pissing me off"));
        assert!(en.contains("\"for real\" only for"));
        assert!(en.contains("«заебал … серьёзно»"));
        assert!(en.contains("No \"heck\", \"darn\", \"fudge\", \"shoot\""));
        // No profanity where the source has none, and «серьёзно» is never
        // "for real" — both regressions observed live.
        assert!(en.contains("If the source has no mat, the output has no mat"));
        assert!(en.contains("«серьёзно» / «серьёзно?» -> \"seriously\""));
        // The softened example that started this must never come back.
        assert!(!en.contains("ты заебал\" -> \"you're killing me"));
    }

    #[test]
    fn test_zoomer_en_bro_rule() {
        let en = build_prompt(0, 0);
        assert!(en.contains("ADDRESS WORDS"));
        assert!(en.contains("NEVER translate them as \"bestie\""));
        assert!(en.contains("\"Брат\" -> \"Bro\""));
        assert!(en.contains("\"брат, как дела?\" -> \"Bro, what's good?\""));
        // Other targets must also reject the cutesy address word.
        let es = build_prompt(0, 3);
        assert!(es.contains("never a cutesy \"bestie\" word"));
    }

    #[test]
    fn test_zoomer_en_chat_abbreviations() {
        let en = build_prompt(0, 0);
        assert!(en.contains("\"реально?\" -> \"fr?\""));
        assert!(en.contains("\"я не знаю\" -> \"idk\""));
        assert!(en.contains("\"в смысле?\" -> \"wym?\""));
        assert!(en.contains("TEXTING ABBREVIATIONS"));
    }

    #[test]
    fn test_embedded_config() {
        let cfg = load_embedded();
        assert!(!cfg.api_key.is_empty());
        assert!(!cfg.api_key.contains("YOUR_GEMINI_API_KEY"));
        assert_eq!(LANGUAGES.len(), 24);
        assert_eq!(STYLES.len(), 3);
        let mut ids: Vec<&str> = LANGUAGES.iter().map(|l| l.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), LANGUAGES.len(), "duplicate language id");
    }
}
