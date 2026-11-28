//! Telex composition core: pure, no I/O.
//!
//! Tone placement, phonotactic checks, auto-restore of English words, double-key escapes
//! and backspace editing. Expected behaviour is pinned by tests/golden.tsv.

use crate::tables::*;
use std::collections::HashMap;

/// Letters composed in one word. Letter number 33 and later are typed literally, so each key
/// costs O(1) instead of re-rendering and re-validating the whole word.
const MAX_WORD_LETTERS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum InputMethod {
    #[default]
    Telex,
    Vni,
}

#[derive(Clone, Debug)]
pub struct Config {
    /// false: hòa, khỏe, thúy (phổ biến). true: hoà, khoẻ, thuý (kiểu mới).
    pub modern_orthography: bool,
    /// Restore English exceptions and ambiguous double-key sequences at the word boundary.
    pub auto_restore_english: bool,
    /// Input method: Telex or VNI.
    pub input_method: InputMethod,
    /// Additional English/foreign words to never add accents to.
    pub custom_words: Vec<String>,
    /// Abbreviations to expand on word boundary (macro table).
    pub macros: HashMap<String, String>,
    /// Whether macro expansion is enabled.
    pub enable_macro: bool,
    /// Telex only: a tone key typed before the vowel ('thfi') is kept as a pending letter and
    /// applied when the vowel arrives ('thì'). false: the old behaviour.
    pub free_tone_order: bool,
    /// Telex only: 'w' with no vowel to horn or breve is a plain letter, not 'ư'.
    pub simple_telex: bool,
    /// Telex only: at the start of a word, a doubled consonant expands to a digraph
    /// (cc=ch, gg=gi, kk=kh, nn=ng, pp=ph, qq=qu, tt=th), as in OpenKey's Quick Telex.
    pub quick_telex: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            modern_orthography: false,
            auto_restore_english: false,
            input_method: InputMethod::Telex,
            custom_words: Vec::new(),
            macros: HashMap::new(),
            enable_macro: false,
            free_tone_order: true,
            simple_telex: false,
            quick_telex: false,
        }
    }
}

/// What the app must do after a key: delete `backspaces` chars before the cursor,
/// then insert `commit`. When `handled` is false the app handles the key itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyResult {
    pub handled: bool,
    pub backspaces: usize,
    pub commit: String,
}

impl KeyResult {
    fn pass() -> Self {
        KeyResult {
            handled: false,
            backspaces: 0,
            commit: String::new(),
        }
    }
}

#[derive(Clone, Debug)]
struct PrevWord {
    raw: Vec<char>,
    chars: Vec<char>,
    tone: u8,
    disabled: bool,
    tone_removed: bool,
}

struct Split {
    initial: String,
    vowel: String,
    fin: String,
    vidx: Vec<usize>,
}

pub struct Telex {
    pub cfg: Config,
    raw: Vec<char>,
    chars: Vec<char>,
    tone: u8,
    disabled: bool,
    has_backspaced: bool,
    tone_removed: bool,
    last_mod: Option<char>,
    prev: Option<PrevWord>,
    prev_trailing: usize,
    /// Length of `raw` right after the last double-key escape (e.g. 'ff' in 'affected').
    escape_at: Option<usize>,
    /// A tone key typed before any vowel: (index in `chars` of the literal letter, tone).
    /// The letter stays on screen until the first vowel arrives.
    pending: Option<(usize, u8)>,
}

fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

fn upper(c: char) -> char {
    c.to_uppercase().next().unwrap_or(c)
}

/// `target` (lowercase) with the case of `like`.
fn cased(target: char, like: char) -> char {
    if like.is_uppercase() {
        upper(target)
    } else {
        target
    }
}

fn is_base_vowel(c: char) -> bool {
    matches!(
        c,
        'a' | 'ă' | 'â' | 'e' | 'ê' | 'i' | 'o' | 'ô' | 'ơ' | 'u' | 'ư' | 'y'
    )
}

fn is_modified_vowel(c: char) -> bool {
    matches!(c, 'ă' | 'â' | 'ê' | 'ô' | 'ơ' | 'ư')
}

/// Open 'huơ', 'khuơ', 'thuơ' (thuở): the 'u' stays plain. 'ươ' needs a final consonant.
/// Only the two-vowel pair: 'hươu' (deer) takes the horn on both vowels.
fn keeps_plain_u(s: &Split) -> bool {
    s.vidx.len() == 2 && s.fin.is_empty() && matches!(s.initial.as_str(), "h" | "kh" | "th")
}

fn in_set(set: &[&str], s: &str) -> bool {
    set.contains(&s)
}

fn tone_form(base: char, tone: u8) -> char {
    VOWEL_TABLE
        .iter()
        .find(|(b, _)| *b == base)
        .map(|(_, forms)| forms[tone as usize])
        .unwrap_or(base)
}

fn hat(c: char) -> Option<char> {
    Some(match c {
        'a' => 'â',
        'A' => 'Â',
        'e' => 'ê',
        'E' => 'Ê',
        'o' => 'ô',
        'O' => 'Ô',
        _ => return None,
    })
}

fn unhat(c: char) -> Option<char> {
    Some(match c {
        'â' => 'a',
        'Â' => 'A',
        'ê' => 'e',
        'Ê' => 'E',
        'ô' => 'o',
        'Ô' => 'O',
        _ => return None,
    })
}

fn unw(c: char) -> Option<char> {
    Some(match c {
        'ă' => 'a',
        'Ă' => 'A',
        'ơ' => 'o',
        'Ơ' => 'O',
        'ư' => 'u',
        'Ư' => 'U',
        _ => return None,
    })
}

/// Quick Telex (OpenKey): the letter that follows a doubled consonant, e.g. 'tt' -> 'th'.
fn quick_second(first: char, second: char) -> Option<char> {
    if first != second {
        return None;
    }
    Some(match first {
        'c' | 'k' | 'p' | 't' => 'h',
        'g' => 'i',
        'n' => 'g',
        'q' => 'u',
        _ => return None,
    })
}

fn upper_char(c: char) -> char {
    c.to_uppercase().next().unwrap_or(c)
}

fn tone_key(c: char) -> Option<u8> {
    Some(match c {
        's' => 1,
        'f' => 2,
        'r' => 3,
        'x' => 4,
        'j' => 5,
        'z' => 0,
        _ => return None,
    })
}

impl Telex {
    pub fn new(cfg: Config) -> Self {
        Telex {
            cfg,
            raw: Vec::new(),
            chars: Vec::new(),
            tone: 0,
            disabled: false,
            has_backspaced: false,
            tone_removed: false,
            last_mod: None,
            prev: None,
            prev_trailing: 0,
            escape_at: None,
            pending: None,
        }
    }

    /// Full reset (cursor moved, focus changed): also forgets the last committed word.
    pub fn reset(&mut self) {
        self.clear_word();
        self.prev = None;
        self.prev_trailing = 0;
    }

    fn clear_word(&mut self) {
        self.raw.clear();
        self.chars.clear();
        self.tone = 0;
        self.disabled = false;
        self.has_backspaced = false;
        self.tone_removed = false;
        self.last_mod = None;
        self.escape_at = None;
        self.pending = None;
    }

    fn commit_word(&mut self) {
        if self.chars.is_empty() {
            self.reset();
            return;
        }
        if self.pending.take().is_some() {
            // The literal pending letter stays as typed: the word is kept as plain text.
            self.disabled = true;
        }
        self.prev = Some(PrevWord {
            raw: self.raw.clone(),
            chars: self.chars.clone(),
            tone: self.tone,
            disabled: self.disabled,
            tone_removed: self.tone_removed,
        });
        self.prev_trailing = 1;
        self.clear_word();
    }

    fn restore_prev_word(&mut self) {
        if let Some(p) = self.prev.take() {
            self.raw = p.raw;
            self.chars = p.chars;
            self.tone = p.tone;
            self.disabled = p.disabled;
            self.tone_removed = p.tone_removed;
            // Editing a finished word: never auto-restore it to English on the next boundary.
            self.has_backspaced = true;
        }
    }

    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    pub fn displayed(&self) -> String {
        if self.disabled {
            return self.chars.iter().collect();
        }
        self.render()
    }

    /// Freezes the word as it is on screen; later keys are appended literally.
    fn freeze_literal(&mut self) {
        self.chars = self.render().chars().collect();
        self.tone = 0;
        self.disabled = true;
        self.pending = None;
    }

    /// A double-key escape ('aa' -> 'aa', 'ss' -> 's'): the word is frozen and remembers where it
    /// happened, so that a word with letters after the escape can be restored to its raw keys.
    fn disable_as_literal(&mut self) {
        self.freeze_literal();
        self.escape_at = Some(self.raw.len());
    }

    fn disable_as_raw(&mut self) {
        self.chars = self.raw.clone();
        self.tone = 0;
        self.disabled = true;
        self.pending = None;
    }

    fn split(&self) -> Split {
        let skip = self.pending.map(|(p, _)| p);
        let lc: Vec<char> = self
            .chars
            .iter()
            .enumerate()
            .filter(|(i, _)| Some(*i) != skip)
            .map(|(_, &c)| lower(c))
            .collect();
        let n = lc.len();
        let mut i = 0;
        if n >= 2 && lc[0] == 'q' && lc[1] == 'u' {
            i = 2;
        } else if n >= 2 && lc[0] == 'g' && lc[1] == 'i' {
            i = if n >= 3 && is_base_vowel(lc[2]) { 2 } else { 1 };
        } else {
            while i < n && !is_base_vowel(lc[i]) {
                i += 1;
            }
        }
        let initial: String = lc[..i].iter().collect();
        let mut vidx = Vec::new();
        while i < n && is_base_vowel(lc[i]) {
            vidx.push(i);
            i += 1;
        }
        let vowel: String = vidx.iter().map(|&k| lc[k]).collect();
        let fin: String = lc[i..].iter().collect();
        Split {
            initial,
            vowel,
            fin,
            vidx,
        }
    }

    fn tone_target(&self, s: &Split) -> Option<usize> {
        let v = &s.vidx;
        let k = v.len();
        if k == 0 {
            return None;
        }
        if k == 1 {
            return Some(v[0]);
        }
        // 'ươ' / 'ưo': the tone goes on 'ơ'.
        for pos in 0..k - 1 {
            let c1 = lower(self.chars[v[pos]]);
            let c2 = lower(self.chars[v[pos + 1]]);
            if c1 == 'ư' && (c2 == 'ơ' || c2 == 'o') {
                return Some(v[pos + 1]);
            }
        }
        // Otherwise the first modified vowel (ă â ê ô ơ ư) takes it.
        for &idx in v {
            if is_modified_vowel(lower(self.chars[idx])) {
                return Some(idx);
            }
        }
        if k == 2 {
            if !s.fin.is_empty() {
                return Some(v[1]); // toán, hoàng
            }
            if matches!(s.vowel.as_str(), "oa" | "oe" | "uy") {
                return Some(if self.cfg.modern_orthography {
                    v[1]
                } else {
                    v[0]
                });
            }
            return Some(v[0]);
        }
        Some(v[1]) // oai, oay, uya, khuỷu, ngoèo
    }

    /// 'uu' + horn key -> 'ưu' (Lưu, lựu): the first u takes the horn. Returns false otherwise.
    fn horn_first_u(&mut self, s: &Split) -> bool {
        if s.vowel != "uu" {
            return false;
        }
        let i1 = s.vidx[0];
        self.chars[i1] = cased('ư', self.chars[i1]);
        true
    }

    /// 'uo' -> 'ươ' (both horned). An open 'huơ' / 'khuơ' / 'thuơ' keeps the plain 'u'.
    fn horn_uo(&mut self, s: &Split, i1: usize, i2: usize) {
        let u = if keeps_plain_u(s) { 'u' } else { 'ư' };
        self.chars[i1] = cased(u, self.chars[i1]);
        self.chars[i2] = cased('ơ', self.chars[i2]);
    }

    fn render(&self) -> String {
        if self.chars.is_empty() {
            return String::new();
        }
        if self.tone == 0 {
            return self.chars.iter().collect();
        }
        let s = self.split();
        match self.tone_target(&s) {
            None => self.chars.iter().collect(),
            Some(t) => {
                let mut out = self.chars.clone();
                out[t] = tone_form(out[t], self.tone);
                out.into_iter().collect()
            }
        }
    }

    /// Vietnamese phonotactics check of the current syllable.
    fn is_valid(&self, committed: bool) -> bool {
        if self.chars.is_empty() {
            return true;
        }
        let skip = self.pending.map(|(p, _)| p);
        let lc: Vec<char> = self
            .chars
            .iter()
            .enumerate()
            .filter(|(i, _)| Some(*i) != skip)
            .map(|(_, &c)| lower(c))
            .collect();
        if lc.iter().any(|c| matches!(c, 'f' | 'j' | 'w' | 'z')) {
            return false;
        }
        let s = self.split();
        let initials = if committed {
            VALID_INITIALS
        } else {
            VALID_INITIALS_TYPING
        };
        if !in_set(initials, &s.initial) {
            return false;
        }
        if s.vowel.is_empty() {
            if !s.fin.is_empty() {
                return false;
            }
            // A lone 'đ' (dd) stays Vietnamese at commit, like UniKey.
            return !committed || s.initial == "đ";
        }
        // A second vowel group after the final consonant: 'update', 'service', 'mode'.
        let last_v = *s.vidx.last().unwrap();
        if lc[last_v + 1..].iter().any(|&c| is_base_vowel(c)) {
            return false;
        }
        let first_v = s.vowel.chars().next().unwrap();
        let init = s.initial.as_str();
        if init == "c" && matches!(first_v, 'i' | 'e' | 'ê' | 'y') {
            return false;
        }
        if (init == "gh" || init == "ngh") && !matches!(first_v, 'i' | 'e' | 'ê') {
            return false;
        }
        if init == "k" && !matches!(first_v, 'i' | 'e' | 'ê' | 'y') {
            return false;
        }
        let fin = s.fin.as_str();
        if !fin.is_empty() && !in_set(VALID_FINALS, fin) {
            return false;
        }
        let nuclei = if committed {
            NUCLEI_COMMITTED
        } else {
            NUCLEI_TYPING
        };
        // While typing, 'uu' is the start of 'ưu' (Lưu): the horn key comes next.
        let typing_uu = !committed && s.fin.is_empty() && s.vowel == "uu";
        let nucleus = if typing_uu { "ưu" } else { s.vowel.as_str() };
        if !in_set(nuclei, nucleus) {
            return false;
        }
        if s.vowel == "oo" {
            let ok = if committed {
                matches!(fin, "c" | "ng")
            } else {
                matches!(fin, "" | "c" | "n" | "ng")
            };
            if !ok {
                return false;
            }
        }
        if in_set(STOP_FINALS, fin) {
            if matches!(self.tone, 2..=4) {
                return false;
            }
            if committed && self.tone == 0 {
                return false;
            }
        }
        if committed && !fin.is_empty() {
            if in_set(NO_FINAL_NUCLEI, &s.vowel) {
                return false;
            }
            // Vietnamese spells these 'inh' / 'ich' (things, kings).
            if s.vowel == "i" && (fin == "ng" || fin == "c") {
                return false;
            }
        }
        if committed
            && !init.is_empty()
            && fin.is_empty()
            && in_set(FORBIDDEN_OPEN_NUCLEI, &s.vowel)
        {
            return false;
        }
        true
    }

    /// After a Backspace on a frozen word: finds the longest raw prefix whose composition is the
    /// text on screen and makes that composition live again. Nothing is emitted. If no prefix
    /// matches, the frozen state is kept exactly as it was.
    fn revive_frozen(&mut self) {
        let target: String = self.chars.iter().collect();
        let raw = self.raw.clone();
        let saved = (
            self.raw.clone(),
            self.chars.clone(),
            self.tone,
            self.disabled,
            self.last_mod,
            self.escape_at,
            self.tone_removed,
        );
        for k in (1..=raw.len()).rev() {
            self.clear_word();
            for &ch in &raw[..k] {
                let old = self.displayed();
                self.process(ch, &old);
            }
            if self.displayed() == target {
                // The replay set escape_at itself, so a still-frozen prefix can revive again.
                self.has_backspaced = true;
                return;
            }
        }
        (
            self.raw,
            self.chars,
            self.tone,
            self.disabled,
            self.last_mod,
            self.escape_at,
            self.tone_removed,
        ) = saved;
        self.has_backspaced = true;
    }

    /// Backspace: deletes the last visible character, keeping the tone when it can.
    pub fn backspace(&mut self) -> KeyResult {
        if self.raw.is_empty() && self.chars.is_empty() {
            // Erasing the boundary after a committed word brings that word back for editing.
            if self.prev.is_some() && self.prev_trailing > 0 {
                self.prev_trailing -= 1;
                if self.prev_trailing == 0 {
                    self.restore_prev_word();
                }
            }
            return KeyResult::pass();
        }
        self.has_backspaced = true;
        if self.disabled {
            self.raw.pop();
            self.chars.pop();
            if self.chars.is_empty() {
                self.clear_word();
                return KeyResult::pass();
            }
            // A frozen word can resume composition if Backspace returns to an explicit edit.
            if (self.escape_at.is_some() || self.tone_removed) && self.raw.len() <= MAX_WORD_LETTERS
            {
                self.revive_frozen();
            }
            return KeyResult::pass();
        }
        let old = self.displayed();
        if old.is_empty() {
            self.clear_word();
            return KeyResult::pass();
        }
        let s = self.split();
        let target = self.tone_target(&s);
        let removed = self.chars.len() - 1;
        self.chars.pop();
        self.raw.pop();
        if self.pending.is_some_and(|(p, _)| p >= self.chars.len()) {
            self.pending = None;
        }
        if self.chars.is_empty() {
            self.clear_word();
            return KeyResult::pass();
        }
        let s2 = self.split();
        if s2.vidx.is_empty() || Some(removed) == target {
            self.tone = 0;
        }
        let new = self.displayed();
        let old_n = old.chars().count();
        let new_n = new.chars().count();
        if old_n == new_n + 1 && old.starts_with(new.as_str()) {
            return KeyResult::pass();
        }
        KeyResult {
            handled: true,
            backspaces: old_n,
            commit: new,
        }
    }

    /// One printable character. Letters (or digits in VNI) compose; anything else ends the word.
    pub fn key(&mut self, ch: char) -> KeyResult {
        let is_vni = self.cfg.input_method == InputMethod::Vni;
        let is_vni_digit = is_vni && ch.is_ascii_digit() && !self.chars.is_empty();
        if !ch.is_alphabetic() && !is_vni_digit {
            return self.boundary(ch);
        }
        if self.raw.len() >= MAX_WORD_LETTERS {
            // Past the cap: freeze the word once, then append literally. Nothing is re-rendered.
            if !self.disabled {
                self.freeze_literal();
                self.escape_at = None;
            }
            self.raw.push(ch);
            self.chars.push(ch);
            return KeyResult::pass();
        }
        let old = self.displayed();
        self.process(ch, &old);
        let new = self.displayed();
        let mut appended = old.clone();
        appended.push(ch);
        if new == appended {
            return KeyResult::pass();
        }
        let o: Vec<char> = old.chars().collect();
        let n: Vec<char> = new.chars().collect();
        let common = o.iter().zip(n.iter()).take_while(|(a, b)| a == b).count();
        KeyResult {
            handled: true,
            backspaces: o.len() - common,
            commit: n[common..].iter().collect(),
        }
    }

    fn find_macro(&self, raw: &str) -> Option<String> {
        if let Some(exp) = self.cfg.macros.get(raw) {
            return Some(exp.clone());
        }
        let lc = raw.to_lowercase();
        if let Some(exp) = self.cfg.macros.get(&lc) {
            if raw.chars().all(|c| c.is_uppercase()) {
                return Some(exp.to_uppercase());
            }
            if raw.chars().next().is_some_and(|c| c.is_uppercase()) {
                let mut chars = exp.chars();
                if let Some(first) = chars.next() {
                    return Some(first.to_uppercase().collect::<String>() + chars.as_str());
                }
            }
            return Some(exp.clone());
        }
        None
    }

    /// A deliberate double-key escape: a tone key typed twice ('tesst', 'resst', 'caasst'), with
    /// the letters after it forming one Vietnamese final. Such a word keeps its letters on
    /// screen. The gate: the word without the doubled key, typed on a fresh engine, must be a
    /// valid Vietnamese syllable ('tesst' -> 'test': 'tét' is valid). 'beseech' doubles 'e', a
    /// mark key, so it is not a deliberate escape.
    fn deliberate_escape(&self) -> bool {
        if !self.disabled {
            return false;
        }
        let Some(n) = self.escape_at else {
            return false;
        };
        if n < 2 || self.raw.len() <= n {
            return false;
        }
        let (a, b) = (lower(self.raw[n - 1]), lower(self.raw[n - 2]));
        let tone_key = match self.cfg.input_method {
            InputMethod::Telex => tone_key(a).is_some_and(|t| t != 0),
            InputMethod::Vni => ('1'..='5').contains(&a),
        };
        if a != b || !tone_key {
            return false;
        }
        let tail: String = self.raw[n..].iter().map(|&c| lower(c)).collect();
        if !matches!(
            tail.as_str(),
            "c" | "ch" | "m" | "n" | "ng" | "nh" | "p" | "t"
        ) {
            return false;
        }
        let mut alt = self.raw.clone();
        alt.remove(n - 1);
        let mut replay = Telex::new(self.cfg.clone());
        for &c in &alt {
            replay.key(c);
        }
        !replay.disabled && replay.is_valid(false)
    }

    fn boundary(&mut self, ch: char) -> KeyResult {
        if self.raw.is_empty() && self.chars.is_empty() {
            if self.prev.is_some() {
                self.prev_trailing += 1;
            }
            return KeyResult::pass();
        }
        let mut result = self.end_word(true);
        if result.handled {
            result.commit.push(ch);
        }
        result
    }

    /// Finishes a word before a native key such as Enter or Tab. The caller forwards the key.
    /// Macro expansion is reserved for text separators.
    pub fn finish_word(&mut self) -> KeyResult {
        let result = self.end_word(false);
        self.reset();
        result
    }

    fn end_word(&mut self, expand_macros: bool) -> KeyResult {
        if self.raw.is_empty() && self.chars.is_empty() {
            return KeyResult::pass();
        }
        let old = self.displayed();
        let raw: String = self.raw.iter().collect();

        // 1. Gõ tắt (Macro)
        if expand_macros && self.cfg.enable_macro && !self.has_backspaced && !raw.is_empty() {
            if let Some(expanded) = self.find_macro(&raw) {
                // The expansion is final text: Backspace must not re-open the raw keys.
                self.clear_word();
                self.prev = None;
                return KeyResult {
                    handled: true,
                    backspaces: old.chars().count(),
                    commit: expanded,
                };
            }
        }

        // 2. Validate the completed syllable and optionally restore English exceptions.
        if !self.has_backspaced && !self.tone_removed && old != raw {
            let invalid_syllable = !self.disabled && !self.is_valid(true);
            if invalid_syllable || (self.cfg.auto_restore_english && self.matches_english(&raw)) {
                self.disable_as_raw();
                self.commit_word();
                return KeyResult {
                    handled: true,
                    backspaces: old.chars().count(),
                    commit: raw,
                };
            }
        }
        self.commit_word();
        KeyResult::pass()
    }

    fn matches_english(&self, raw: &str) -> bool {
        let raw_lc = raw.to_lowercase();
        in_set(ENGLISH_COLLISION_WORDS, &raw_lc)
            || self.cfg.custom_words.iter().any(|w| w.to_lowercase() == raw_lc)
            // 'affected', 'arrived': the escape pair is followed by more letters.
            || (self.escape_at.is_some_and(|n| self.raw.len() > n) && !self.deliberate_escape())
    }

    fn process(&mut self, ch: char, old: &str) {
        self.raw.push(ch);
        if self.disabled {
            self.chars.push(ch);
            return;
        }
        let check_prefix = match self.cfg.input_method {
            InputMethod::Telex => self.process_char(ch),
            InputMethod::Vni => self.process_vni(ch),
        };
        if check_prefix && !self.is_valid(false) {
            if self.tone_removed {
                // Keep the manual edit when the next character cannot continue this syllable.
                self.chars = old.chars().chain(std::iter::once(ch)).collect();
                self.tone = 0;
                self.disabled = true;
                self.pending = None;
            } else {
                self.disable_as_raw();
            }
        }
    }

    // Returns whether to check the resulting syllable prefix. Escape sequences and some
    // incomplete vowel combinations are accepted directly.
    fn process_vni(&mut self, ch: char) -> bool {
        // Dấu đ: 9
        if ch == '9' && !self.chars.is_empty() {
            let c0 = self.chars[0];
            let l0 = lower(c0);
            if l0 == 'd' {
                self.chars[0] = cased('đ', c0);
                self.last_mod = Some('9');
                return false;
            } else if l0 == 'đ' && self.last_mod == Some('9') {
                self.chars[0] = cased('d', c0);
                self.chars.push(ch);
                self.disable_as_literal();
                return false;
            }
        }

        // Dấu thanh: 1..=5, 0 xóa dấu
        if matches!(ch, '0'..='5') {
            let s = self.split();
            if !s.vidx.is_empty() {
                let new_tone = match ch {
                    '1' => 1,
                    '2' => 2,
                    '3' => 3,
                    '4' => 4,
                    '5' => 5,
                    _ => 0,
                };
                if new_tone == 0 {
                    if self.tone != 0 {
                        self.tone = 0;
                        self.tone_removed = true;
                        self.last_mod = Some('0');
                        return false;
                    }
                } else {
                    if self.tone == new_tone && self.last_mod == Some(ch) {
                        self.tone = 0;
                        self.chars.push(ch);
                        self.disable_as_literal();
                        return false;
                    }
                    self.tone = new_tone;
                    self.last_mod = Some(ch);
                    return true;
                }
            }
        }

        let s = self.split();

        // 6: thêm mũ â, ê, ô (và escape 66 -> 6)
        if ch == '6' {
            if self.last_mod == Some('6') {
                for &idx in s.vidx.iter().rev() {
                    if let Some(plain) = unhat(self.chars[idx]) {
                        self.chars[idx] = plain;
                    }
                }
                self.chars.push(ch);
                self.disable_as_literal();
                self.last_mod = None;
                return false;
            }
            for &idx in s.vidx.iter().rev() {
                let cur = self.chars[idx];
                if matches!(lower(cur), 'a' | 'e' | 'o') {
                    if let Some(h) = hat(cur) {
                        self.chars[idx] = h;
                        if in_set(CIRCUMFLEX_NUCLEI, &self.split().vowel) {
                            self.last_mod = Some('6');
                            return true;
                        }
                        self.chars[idx] = cur;
                    }
                }
            }
        }

        // 7: thêm móc/râu ơ, ư, ươ (và escape 77 -> 7)
        if ch == '7' {
            if self.last_mod == Some('7') {
                for &idx in s.vidx.iter().rev() {
                    if let Some(p) = unw(self.chars[idx]) {
                        self.chars[idx] = p;
                    }
                }
                self.chars.push(ch);
                self.disable_as_literal();
                self.last_mod = None;
                return false;
            }
            if !s.vidx.is_empty() {
                for pos in 0..s.vidx.len().saturating_sub(1) {
                    let (i1, i2) = (s.vidx[pos], s.vidx[pos + 1]);
                    let (v1, v2) = (lower(self.chars[i1]), lower(self.chars[i2]));
                    if matches!(v1, 'u' | 'ư') && matches!(v2, 'o' | 'ô' | 'ơ') {
                        self.horn_uo(&s, i1, i2);
                        self.last_mod = Some('7');
                        return false;
                    }
                }
                if s.vowel == "ua" && s.initial != "qu" {
                    let i1 = s.vidx[0];
                    self.chars[i1] = cased('ư', self.chars[i1]);
                    self.last_mod = Some('7');
                    return false;
                }
                if self.horn_first_u(&s) {
                    self.last_mod = Some('7');
                    return true;
                }
                for (p, &idx) in s.vidx.iter().enumerate().rev() {
                    let vc = self.chars[idx];
                    let vl = lower(vc);
                    if matches!(vl, 'o' | 'ô' | 'ơ') {
                        self.chars[idx] = cased('ơ', vc);
                        self.last_mod = Some('7');
                        if p > 0 {
                            let prev_idx = s.vidx[p - 1];
                            if lower(self.chars[prev_idx]) == 'u' && !s.fin.is_empty() {
                                self.chars[prev_idx] = cased('ư', self.chars[prev_idx]);
                            }
                        }
                        return true;
                    }
                    if matches!(vl, 'u' | 'ư') {
                        self.chars[idx] = cased('ư', vc);
                        self.last_mod = Some('7');
                        return true;
                    }
                }
            }
        }

        // 8: thêm trăng ă (và escape 88 -> 8)
        if ch == '8' {
            if self.last_mod == Some('8') {
                for &idx in s.vidx.iter().rev() {
                    if let Some(p) = unw(self.chars[idx]) {
                        self.chars[idx] = p;
                    }
                }
                self.chars.push(ch);
                self.disable_as_literal();
                self.last_mod = None;
                return false;
            }
            for &idx in s.vidx.iter().rev() {
                let vc = self.chars[idx];
                let vl = lower(vc);
                if matches!(vl, 'a' | 'ă' | 'â') {
                    self.chars[idx] = cased('ă', vc);
                    self.last_mod = Some('8');
                    return true;
                }
            }
        }

        self.chars.push(ch);
        self.last_mod = None;
        self.fix_open_uo();

        true
    }

    /// Whether the typed consonants plus `key` can still start a syllable.
    fn onset_accepts(&self, key: char) -> bool {
        let mut onset: String = self.chars.iter().map(|&c| lower(c)).collect();
        onset.push(key);
        VALID_INITIALS_TYPING
            .iter()
            .any(|o| o.starts_with(onset.as_str()))
    }

    /// uơ / ưo + final or glide -> ươ. Shared by Telex and VNI: 'hu7o7ng' is 'hương'.
    fn fix_open_uo(&mut self) {
        let s = self.split();
        if (matches!(s.vowel.as_str(), "uơ" | "ưo") && !s.fin.is_empty())
            || matches!(s.vowel.as_str(), "uơi" | "ưoi" | "uơu" | "ưou")
        {
            let (i1, i2) = (s.vidx[0], s.vidx[1]);
            self.chars[i1] = cased('ư', self.chars[i1]);
            self.chars[i2] = cased('ơ', self.chars[i2]);
        }
    }

    fn process_char(&mut self, ch: char) -> bool {
        let cl = lower(ch);

        // Quick Telex: only the second key of a doubled consonant at the very start of a word.
        if self.cfg.quick_telex
            && self.chars.len() == 1
            && self.raw.len() == 2
            && self.pending.is_none()
            && lower(self.raw[0]) == lower(self.chars[0])
        {
            if let Some(second) = quick_second(lower(self.chars[0]), cl) {
                let upper = self.chars[0].is_uppercase() && ch.is_uppercase();
                self.chars
                    .push(if upper { upper_char(second) } else { second });
                self.last_mod = None;
                return false;
            }
        }

        // The first vowel arrives: the pending letter goes, its tone applies to the vowel.
        if let Some((p, t)) = self.pending {
            if matches!(cl, 'a' | 'e' | 'i' | 'o' | 'u' | 'y') {
                self.chars.remove(p);
                self.pending = None;
                self.tone = t;
            }
        }

        // dd -> đ (and ddd -> dd)
        if cl == 'd' && !self.chars.is_empty() {
            let c0 = self.chars[0];
            let l0 = lower(c0);
            if (l0 == 'd' || l0 == 'đ') && (self.chars.len() == 1 || self.last_mod != Some('d')) {
                if l0 == 'd' {
                    self.chars[0] = cased('đ', c0);
                    self.last_mod = Some('d');
                    return false;
                } else if self.last_mod == Some(cl) {
                    self.chars[0] = cased('d', c0);
                    self.chars.push(ch);
                    self.disable_as_literal();
                    return false;
                }
            }
        }

        // Tones: s f r x j, z removes.
        if let Some(new_tone) = tone_key(cl) {
            let s = self.split();
            if !s.vidx.is_empty() {
                if new_tone == 0 {
                    if self.tone != 0 {
                        self.tone = 0;
                        self.tone_removed = true;
                        self.last_mod = Some(cl);
                        return false;
                    }
                } else {
                    if self.tone == new_tone && self.last_mod == Some(cl) {
                        self.tone = 0;
                        self.chars.push(ch);
                        self.disable_as_literal();
                        return false;
                    }
                    self.tone = new_tone;
                    self.last_mod = Some(cl);
                    return true;
                }
            }
            // At least one consonant must precede the key: a word-initial 'f' or 'r' is English
            // ('for', 'from') and keeps the old behaviour.
            if self.cfg.free_tone_order
                && matches!(cl, 'f' | 'j' | 'x')
                && self.pending.is_none()
                && !self.chars.is_empty()
                && s.vidx.is_empty()
                && !self.onset_accepts(cl)
            {
                self.chars.push(ch);
                self.pending = Some((self.chars.len() - 1, new_tone));
                return false;
            }
        }

        let s = self.split();

        // aa -> â, ee -> ê, oo -> ô (and the triple-key escape).
        if matches!(cl, 'a' | 'e' | 'o') {
            for &idx in s.vidx.iter().rev() {
                if let Some(plain) = unhat(self.chars[idx]) {
                    if self.last_mod == Some(cl) {
                        self.chars[idx] = plain;
                        self.chars.push(ch);
                        // 'xoọc', 'boong' really have a double 'oo'.
                        if self.split().vowel != "oo" {
                            self.disable_as_literal();
                        } else {
                            self.raw.pop();
                        }
                        self.last_mod = None;
                        return false;
                    }
                }
            }
            for &idx in s.vidx.iter().rev() {
                let cur = self.chars[idx];
                if lower(cur) == cl {
                    if let Some(h) = hat(cur) {
                        self.chars[idx] = h;
                        if in_set(CIRCUMFLEX_NUCLEI, &self.split().vowel) {
                            self.last_mod = Some(cl);
                            return true;
                        }
                        // e.g. 'oe' + 'o' is 'oeo' (ngoèo), not 'ôe'.
                        self.chars[idx] = cur;
                    }
                }
            }
        }

        // w: ă ơ ư ươ, standalone ư, and ww -> w.
        if cl == 'w' {
            if self.last_mod == Some('w') {
                let last = self.chars.len().wrapping_sub(1);
                let n = self.raw.len();
                let standalone = s.vidx.len() == 1
                    && s.vidx[0] == last
                    && matches!(self.chars[last], 'ư' | 'Ư')
                    && n >= 2
                    && lower(self.raw[n - 2]) == 'w'
                    && !(n >= 3 && lower(self.raw[n - 3]) == 'u');
                if standalone {
                    self.chars[last] = self.raw[n - 2];
                } else {
                    for &idx in s.vidx.iter().rev() {
                        if let Some(p) = unw(self.chars[idx]) {
                            self.chars[idx] = p;
                        }
                    }
                    self.chars.push(ch);
                }
                self.disable_as_literal();
                return false;
            }
            if !s.vidx.is_empty() {
                // uo / uô / ưo + w -> ươ
                for pos in 0..s.vidx.len() - 1 {
                    let (i1, i2) = (s.vidx[pos], s.vidx[pos + 1]);
                    let (v1, v2) = (lower(self.chars[i1]), lower(self.chars[i2]));
                    if matches!(v1, 'u' | 'ư') && matches!(v2, 'o' | 'ô' | 'ơ') {
                        self.horn_uo(&s, i1, i2);
                        self.last_mod = Some('w');
                        return false;
                    }
                }
                // ua + w -> ưa (mưa, chưa), but not after 'qu'.
                if s.vowel == "ua" && s.initial != "qu" {
                    let i1 = s.vidx[0];
                    self.chars[i1] = cased('ư', self.chars[i1]);
                    self.last_mod = Some('w');
                    return false;
                }
                if self.horn_first_u(&s) {
                    self.last_mod = Some('w');
                    return true;
                }
                for (p, &idx) in s.vidx.iter().enumerate().rev() {
                    let vc = self.chars[idx];
                    let vl = lower(vc);
                    if matches!(vl, 'a' | 'ă' | 'â') {
                        self.chars[idx] = cased('ă', vc);
                        self.last_mod = Some('w');
                        return true;
                    }
                    if matches!(vl, 'o' | 'ô' | 'ơ') {
                        self.chars[idx] = cased('ơ', vc);
                        self.last_mod = Some('w');
                        if p > 0 {
                            let prev_idx = s.vidx[p - 1];
                            if lower(self.chars[prev_idx]) == 'u' && !s.fin.is_empty() {
                                self.chars[prev_idx] = cased('ư', self.chars[prev_idx]);
                            }
                        }
                        return true;
                    }
                    if matches!(vl, 'u' | 'ư') {
                        self.chars[idx] = cased('ư', vc);
                        self.last_mod = Some('w');
                        return true;
                    }
                }
            }
            if s.vidx.is_empty() && !self.cfg.simple_telex {
                let init: String = self.chars.iter().map(|&c| lower(c)).collect();
                if in_set(VALID_INITIALS, &init) && init != "q" {
                    self.chars.push(cased('ư', ch));
                    self.last_mod = Some('w');
                    return false;
                }
            }
        }

        self.chars.push(ch);
        self.last_mod = None;

        self.fix_open_uo();

        true
    }

    /// Simulates an app text field: feeds keys ('\u{8}' is Backspace) and returns the text.
    pub fn feed(&mut self, text: &str) -> String {
        self.reset();
        let mut screen: Vec<char> = Vec::new();
        for ch in text.chars() {
            let r = if ch == '\u{8}' {
                self.backspace()
            } else {
                self.key(ch)
            };
            if r.handled {
                for _ in 0..r.backspaces {
                    screen.pop();
                }
                screen.extend(r.commit.chars());
            } else if ch == '\u{8}' {
                screen.pop();
            } else {
                screen.push(ch);
            }
        }
        screen.into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(s: &str) -> String {
        Telex::new(Config::default()).feed(s)
    }

    #[test]
    fn words() {
        let cases = [
            (
                "Kieemr tra mays tooi hieenj taij",
                "Kiểm tra máy tôi hiện tại",
            ),
            (
                "toanf booj gox vaof terminal cuar banj ddang bij looix",
                "toàn bộ gõ vào terminal của bạn đang bị lỗi",
            ),
            ("vieetj nam", "việt nam"),
            ("nguowif", "người"),
            ("dduwowcj", "được"),
            ("hoaf", "hòa"),
            ("khoer", "khỏe"),
            ("thuys", "thúy"),
            ("quas", "quá"),
            ("gias", "giá"),
            ("giuwowngf", "giường"),
            ("muwa muaw", "mưa mưa"),
            ("cuwar", "cửa"),
            ("trawng", "trăng"),
            ("khuyeens", "khuyến"),
            ("ruwowuj", "rượu"),
            ("hoawcj", "hoặc"),
            ("khoong", "không"),
            ("VIEETJ NAM", "VIỆT NAM"),
            ("w", "ư"),
            ("ww", "w"),
            ("aa aaa", "â aa"),
            ("ddi dddi", "đi ddi"),
        ];
        for (input, want) in cases {
            assert_eq!(feed(input), want, "input {input:?}");
        }
    }

    #[test]
    fn english_restore() {
        let mut t = Telex::new(Config {
            auto_restore_english: true,
            ..Default::default()
        });
        for w in [
            "window", "software", "book", "issue", "pass", "user", "docker", "case", "fix", "for",
            "terminal",
        ] {
            assert_eq!(t.feed(&format!("{w} ")), format!("{w} "), "word {w}");
        }
    }

    #[test]
    fn default_keeps_syllable_checks_and_supports_manual_escape() {
        assert_eq!(feed("test. thiss ass "), "tét. this as ");
        assert_eq!(feed("tacf luow "), "tacf luow ");
    }

    #[test]
    fn explicit_tone_removal_survives_word_finalization() {
        for auto_restore_english in [false, true] {
            for (input_method, cases) in [
                (
                    InputMethod::Telex,
                    [
                        ("tacsz", "tac"),
                        ("tieengsz", "tiêng"),
                        ("caszz", "caz"),
                        ("caszz\u{8}s", "cá"),
                        ("tesst", "test"),
                    ],
                ),
                (
                    InputMethod::Vni,
                    [
                        ("tac10", "tac"),
                        ("tie6ng10", "tiêng"),
                        ("ca100", "ca0"),
                        ("ca100\u{8}1", "cá"),
                        ("Te11t", "Te1t"),
                    ],
                ),
            ] {
                let mut t = Telex::new(Config {
                    input_method,
                    auto_restore_english,
                    ..Default::default()
                });
                for (input, expected) in cases {
                    for boundary in [' ', '.', '\n', '\t'] {
                        assert_eq!(
                            t.feed(&format!("{input}{boundary}")),
                            format!("{expected}{boundary}"),
                            "{input_method:?} restore={auto_restore_english} input={input:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn macro_backspace_never_reopens_raw_keys() {
        let mut macros = HashMap::new();
        macros.insert("vn".into(), "Việt Nam".into());
        let mut t = Telex::new(Config {
            enable_macro: true,
            macros,
            ..Default::default()
        });
        // Each Backspace removes one on-screen character of the expansion, never 'vn'.
        assert_eq!(t.feed("hi vn \u{8}\u{8}\u{8}"), "hi Việt N");
        assert_eq!(t.feed("hi vn \u{8}"), "hi Việt Nam");
        // 'hi Việt Nam ' has 12 characters.
        assert_eq!(t.feed(&format!("hi vn {}", "\u{8}".repeat(12))), "");
    }

    #[test]
    fn escaped_english_restored_when_letters_follow() {
        let mut t = Telex::new(Config {
            auto_restore_english: true,
            ..Default::default()
        });
        for (input, want) in [
            ("affected ", "affected "),
            ("arrived ", "arrived "),
            ("arrive ", "arrive "),
            ("affair ", "affair "),
            ("arrest ", "arrest "),
            // The escape pair ends the word: today's behaviour is kept.
            ("aff ", "af "),
            ("pass ", "pass "),
            ("as ", "á "),
        ] {
            assert_eq!(t.feed(input), want, "input {input:?}");
        }
        let mut off = Telex::new(Config {
            auto_restore_english: false,
            ..Default::default()
        });
        assert_eq!(off.feed("affected "), "afected ");
    }

    #[test]
    fn deliberate_escape_keeps_letters() {
        let mut t = Telex::new(Config {
            auto_restore_english: true,
            ..Default::default()
        });
        for (input, want) in [
            ("Tesst ", "Test "),
            ("tesst ", "test "),
            ("Tesst.", "Test."),
            ("resst ", "rest "),
            // Ordinary English with a double key and letters after it: unchanged.
            ("assert ", "assert "),
            ("lesson ", "lesson "),
            ("message ", "message "),
            ("passport ", "passport "),
            ("misstep ", "misstep "),
            ("affected ", "affected "),
            ("arrived ", "arrived "),
            ("lasso ", "lasso "),
            ("posse ", "posse "),
            ("class ", "class "),
            ("pass ", "pass "),
            ("coffee ", "coffee "),
            ("Mississippi ", "Mississippi "),
            ("beseech ", "beseech "),
            ("Caasst ", "Câst "),
            // A word ending at the escape keeps today's behaviour.
            ("Tess ", "Tes "),
        ] {
            assert_eq!(t.feed(input), want, "input {input:?}");
        }
        // VNI: the doubled tone key is dropped the same way.
        let mut vni = Telex::new(Config {
            input_method: InputMethod::Vni,
            ..Default::default()
        });
        assert_eq!(vni.feed("Te11t "), "Te1t ");
    }

    #[test]
    fn open_uo_keeps_plain_u_after_h_and_th() {
        let mut t = Telex::new(Config::default());
        for (input, want) in [
            ("thuowr ", "thuở "),
            ("huow ", "huơ "),
            ("khuow ", "khuơ "),
            ("thuowng ", "thương "),
            ("quowr ", "quở "),
            // Other open 'ươ' syllables stay rejected.
            ("luow ", "luow "),
        ] {
            assert_eq!(t.feed(input), want, "input {input:?}");
        }
    }

    #[test]
    fn long_word_is_literal_past_cap() {
        let mut t = Telex::new(Config::default());
        let input: String = "bcdfgh".chars().cycle().take(100_000).collect();
        assert_eq!(t.feed(&input), input);
    }

    #[test]
    fn long_word_backspace_stays_consistent() {
        let mut t = Telex::new(Config::default());
        let word = "b".repeat(40);
        assert_eq!(
            t.feed(&format!("{word}{}", "\u{8}".repeat(10))),
            "b".repeat(30)
        );
        assert_eq!(t.feed(&format!("{word}{}", "\u{8}".repeat(40))), "");
        assert_eq!(t.feed(&format!("{word} ")), format!("{word} "));
    }

    #[test]
    fn backspace_revives_frozen_word() {
        let mut t = Telex::new(Config::default());
        for (input, want) in [
            ("Baorr\u{8}r", "Bảo"),
            ("Baorrn\u{8}\u{8}r", "Bảo"),
            ("Baorr\u{8}s", "Báo"),
            ("Baorr\u{8}\u{8}\u{8}aor", "Bảo"),
            ("hoaff\u{8}f", "hòa"),
            ("Vieetjj\u{8}j", "Việt"),
            ("tieengss\u{8}s", "tiếng"),
            ("aaa\u{8}s", "á"),
            ("Baorr\u{8}", "Bao"),
            ("Baorr\u{8}\u{8}\u{8}\u{8}Baor", "Bảo"),
            ("BAORR\u{8}R", "BẢO"),
            ("Baorr\u{8}r ", "Bảo "),
            ("facebook\u{8}\u{8}", "facebo"),
        ] {
            assert_eq!(t.feed(input), want, "input {input:?}");
        }
        let mut vni = Telex::new(Config {
            input_method: InputMethod::Vni,
            ..Default::default()
        });
        assert_eq!(vni.feed("ba11\u{8}1"), "bá");
    }

    #[test]
    fn horn_on_uu_takes_first_u() {
        let mut t = Telex::new(Config::default());
        for (input, want) in [
            ("Luuw ", "Lưu "),
            ("luuwj ", "lựu "),
            ("huuw ", "hưu "),
            ("cuuws ", "cứu "),
            ("muuw ", "mưu "),
            ("uuw ", "ưu "),
            ("LUUW ", "LƯU "),
            // Double horn key escapes, as for other 'ww' inputs.
            ("Luuww ", "Luuw "),
            ("Luuw\u{8}", "Lư"),
            ("Luuw\u{8}u ", "Lưu "),
            // Other rimes keep their behaviour.
            ("Luu ", "Luu "),
            ("ruouwj ", "rượu "),
            ("muoiw ", "mươi "),
            ("tuw ", "tư "),
            ("tuaw ", "tưa "),
            ("duongw ", "dương "),
        ] {
            assert_eq!(t.feed(input), want, "input {input:?}");
        }
        let mut vni = Telex::new(Config {
            input_method: InputMethod::Vni,
            ..Default::default()
        });
        assert_eq!(vni.feed("Luu7 "), "Lưu ");
        assert_eq!(vni.feed("luu72 "), "lừu ");
    }

    /// Every Backspace leaves the engine's composition as the tail of the screen, and an
    /// app-handled Backspace removes exactly one character.
    #[test]
    fn backspace_screen_stays_consistent_random() {
        let alphabet: Vec<char> = "aaeooowwrrssffxjzbh\u{8}".chars().collect();
        let mut seed: u64 = 0x2545_F491_4F6C_DD1D;
        for _ in 0..2000 {
            let mut t = Telex::new(Config::default());
            let mut screen: Vec<char> = Vec::new();
            let mut keys = Vec::new();
            for _ in 0..60 {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let ch = alphabet[(seed >> 33) as usize % alphabet.len()];
                keys.push(ch);
                let before = screen.len();
                if ch == '\u{8}' {
                    let r = t.backspace();
                    if r.handled {
                        for _ in 0..r.backspaces {
                            screen.pop();
                        }
                        screen.extend(r.commit.chars());
                    } else {
                        screen.pop();
                        assert_eq!(screen.len() + 1, before.max(1), "keys {keys:?}");
                    }
                } else {
                    let r = t.key(ch);
                    if r.handled {
                        for _ in 0..r.backspaces {
                            screen.pop();
                        }
                        screen.extend(r.commit.chars());
                    } else {
                        screen.push(ch);
                    }
                }
                let disp: Vec<char> = t.displayed().chars().collect();
                assert!(
                    screen.ends_with(&disp),
                    "keys {keys:?}: screen {screen:?}, composing {disp:?}"
                );
            }
        }
    }

    #[test]
    fn modern_orthography() {
        let mut t = Telex::new(Config {
            modern_orthography: true,
            auto_restore_english: true,
            ..Default::default()
        });
        assert_eq!(t.feed("hoaf khoer thuys"), "hoà khoẻ thuý");
    }

    /// Every case in tests/golden.tsv; regenerate with `python3 -I tools/golden.py update`.
    #[test]
    fn golden_cases() {
        let mut t = Telex::new(Config::default());
        let (mut total, mut changed) = (0, Vec::new());
        for line in include_str!("../tests/golden.tsv").lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let cols: Vec<&str> = line.split('\t').collect();
            assert!(
                cols.len() == 3 && cols[2] == ";",
                "bad golden line: {line:?}"
            );
            let unesc = |s: &str| s.replace("\\b", "\u{8}").replace("\\\\", "\\");
            let (input, want) = (unesc(cols[0]), unesc(cols[1]));
            total += 1;
            let got = t.feed(&input);
            if got != want {
                changed.push(format!("{input:?}: want {want:?}, got {got:?}"));
            }
        }
        assert!(total > 10_000, "golden set too small: {total}");
        assert!(
            changed.is_empty(),
            "{} of {total} golden cases changed:\n{}",
            changed.len(),
            changed[..changed.len().min(20)].join("\n")
        );
    }

    #[test]
    fn backspace_keeps_tone() {
        assert_eq!(feed("hoafn\u{8}"), "hòa");
        assert_eq!(feed("tieengs\u{8}"), "tiến");
    }

    #[test]
    fn vni_typing() {
        let mut t = Telex::new(Config {
            input_method: InputMethod::Vni,
            ..Default::default()
        });
        let cases = [
            ("Vie6t5 Nam d9e5p", "Việt Nam đẹp"),
            ("toan1", "toán"),
            ("d9i", "đi"),
            ("mu7a", "mưa"),
            ("d9u7o7ng2", "đường"),
            ("kho6ng", "không"),
            ("d99", "d9"),
            ("a66", "a6"),
            ("toan11", "toan1"),
            ("123 456", "123 456"),
        ];
        for (input, want) in cases {
            assert_eq!(t.feed(input), want, "VNI input {input:?}");
        }
    }

    #[test]
    fn macro_expansion() {
        let mut macros = HashMap::new();
        macros.insert("vn".into(), "Việt Nam".into());
        macros.insert("hn".into(), "Hà Nội".into());
        let mut t = Telex::new(Config {
            enable_macro: true,
            macros,
            ..Default::default()
        });
        assert_eq!(t.feed("vn "), "Việt Nam ");
        assert_eq!(t.feed("VN "), "VIỆT NAM ");
        assert_eq!(t.feed("Vn "), "Việt Nam ");
        assert_eq!(t.feed("hn."), "Hà Nội.");
    }

    #[test]
    fn custom_english_words() {
        let mut t = Telex::new(Config {
            auto_restore_english: true,
            custom_words: vec!["this".into(), "test".into()],
            ..Default::default()
        });
        assert_eq!(t.feed("this "), "this ");
        assert_eq!(t.feed("This "), "This ");
        assert_eq!(t.feed("test "), "test ");
    }
}
