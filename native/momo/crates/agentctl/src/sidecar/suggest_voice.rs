//! The bridge's register and restatement rules (`resources/gui-bridge/modes/next-prompt-core.ts`: `koreanRegisterOf`,
//! `matchRegister`, `SentMessages`, `requestParts`, `WorkInHand`) for a tab of another backend, whose lane has no omp process to run them in
//! (AGENTS.md › No duplicate of stock logic, case b). The tests below are `bridge-next-prompt-core.test.ts`'s own
//! cases; a change to either copy changes both.

/// The Korean register of a message: polite (존댓말) or casual (반말).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Register {
    Casual,
    Polite,
}

/// A Hangul syllable or jamo.
pub(super) fn hangul(c: char) -> bool {
    matches!(c, '\u{AC00}'..='\u{D7A3}' | '\u{1100}'..='\u{11FF}' | '\u{3130}'..='\u{318F}' | '\u{A960}'..='\u{A97F}' | '\u{D7B0}'..='\u{D7FF}')
}

/// `TRAILING`: what follows the last word (spaces, punctuation, symbols, emoji, compatibility jamo such as ㅋㅋ).
fn trailing(c: char) -> bool {
    matches!(c, '\u{3131}'..='\u{318E}') || !c.is_alphanumeric()
}

fn without_trailing(text: &str) -> &str {
    text.trim_end_matches(trailing)
}

/// `POLITE_END`: 해요체 `…요`, 하십시오체 `…니다`/`…니까`, contracted `…죠`.
fn polite_end(body: &str) -> bool {
    body.ends_with('요') || body.ends_with("니다") || body.ends_with("니까") || body.ends_with('죠')
}

/// `NOUN_YO`: nouns that end in 요 and say nothing about the register.
fn noun_yo(body: &str) -> bool {
    ["필요", "중요", "주요"]
        .iter()
        .any(|noun| body.ends_with(noun))
}

/// `CASUAL_END`: last syllables of a 해체, 해라체 or 음슴체 sentence end.
const CASUAL_END: &str =
    "해줘봐놔와가써돼래자어아야지네게께데걸까나냐니고다라때져워려음함임됨듯셈응";

/// `koreanRegisterOf`: the register one message ends in, or none (no Korean ending, a noun, a link).
pub(super) fn register_of(text: &str) -> Option<Register> {
    let end = without_trailing(text);
    let last = end.chars().last().filter(|c| hangul(*c))?;
    if polite_end(end) && !noun_yo(end) {
        return Some(Register::Polite);
    }
    CASUAL_END.contains(last).then_some(Register::Casual)
}

/// `koreanRegister`: the register most of `lines` end in; none on a tie or when none ends in Korean.
pub(super) fn majority<'a>(lines: impl IntoIterator<Item = &'a str>) -> Option<Register> {
    let (mut casual, mut polite) = (0usize, 0usize);
    for line in lines {
        match register_of(line) {
            Some(Register::Casual) => casual += 1,
            Some(Register::Polite) => polite += 1,
            None => {}
        }
    }
    match casual.cmp(&polite) {
        std::cmp::Ordering::Greater => Some(Register::Casual),
        std::cmp::Ordering::Less => Some(Register::Polite),
        std::cmp::Ordering::Equal => None,
    }
}

/// `TO_CASUAL`: a polite end's 반말 form (주세요 → 줘, 되나요 → 돼, 죠 → 지, 요 after a 해체 syllable); none when no
/// listed form fits.
fn to_casual(body: &str) -> Option<String> {
    const BEFORE_YO: &str = "해줘봐놔와가써돼래어아지네게께데까나고워져려서걸대내";
    if let Some(stem) = body.strip_suffix("주세요") {
        return Some(format!("{stem}줘"));
    }
    if let Some(stem) = body.strip_suffix("되나요") {
        return Some(format!("{stem}돼"));
    }
    if let Some(stem) = body.strip_suffix('죠') {
        return Some(format!("{stem}지"));
    }
    let stem = body.strip_suffix('요')?;
    stem.chars()
        .last()
        .filter(|c| BEFORE_YO.contains(*c))
        .map(|_| stem.to_owned())
}

/// `DEFERENCE`: an honorific verb (주시, 하세, 계시, 보실 …), a humble one (드리, 드려) or a humble pronoun.
fn deference(text: &str) -> bool {
    const STEMS: [&str; 10] = ["주", "하", "되", "보", "가", "오", "있으", "계", "알", "드"];
    const HONORIFIC: [char; 5] = ['시', '실', '셔', '세', '십'];
    const HUMBLE: [&str; 7] = ["저는", "제가", "저희", "저도", "저를", "저한테", "저에게"];
    if ["드리", "드려", "드릴"]
        .iter()
        .any(|word| text.contains(word))
    {
        return true;
    }
    for stem in STEMS {
        let mut from = 0;
        while let Some(at) = text[from..].find(stem) {
            let after = from + at + stem.len();
            if text[after..]
                .chars()
                .next()
                .is_some_and(|c| HONORIFIC.contains(&c))
            {
                return true;
            }
            from = after;
        }
    }
    text.split_whitespace().any(|word| HUMBLE.contains(&word))
}

/// A 반말 sentence end's polite form for a polite user: only the ends a noun never has (줘, 돼, ㄹ래, ㄹ까, 지?).
fn polite_form(body: &str, question: bool) -> String {
    if let Some(stem) = body.strip_suffix('줘') {
        return format!("{stem}주세요");
    }
    if body.ends_with('돼') {
        return format!("{body}요");
    }
    let mut chars = body.chars().rev();
    let last = chars.next();
    // ㄹ as the final consonant of the syllable before (할까, 줄래, 볼래): a verb ending, never a noun (미래).
    let before = chars
        .next()
        .map_or(u32::MAX, |c| u32::from(c).wrapping_sub(0xAC00));
    if matches!(last, Some('래' | '까')) && before < 11172 && before % 28 == 8 {
        return format!("{body}요");
    }
    if question && let Some(stem) = body.strip_suffix('지') {
        return format!("{stem}죠");
    }
    body.to_owned()
}

/// `text` split after each sentence's closing mark (`.!?。！？` followed by white space).
fn sentences(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if matches!(c, '.' | '!' | '?' | '。' | '！' | '？')
            && chars.peek().is_some_and(|(_, next)| next.is_whitespace())
        {
            let end = at + c.len_utf8();
            out.push(&text[start..end]);
            while chars.peek().is_some_and(|(_, next)| next.is_whitespace()) {
                chars.next();
            }
            start = chars.peek().map_or(text.len(), |(next, _)| *next);
        }
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// `matchRegister`: a Korean candidate in the user's register, or none when it cannot be. For a casual user each
/// sentence's polite end becomes its 반말 form; a polite end with no listed form, or an honorific or humble word left,
/// drops the line. For a polite user only 반말 ends a noun never has gain their polite form, and nothing is dropped: a
/// polite user is never pushed to 반말. Text without Hangul, or no register, passes unchanged.
pub(super) fn match_register(text: &str, register: Option<Register>) -> Option<String> {
    let Some(register) = register else {
        return Some(text.to_owned());
    };
    if !text.chars().any(hangul) {
        return Some(text.to_owned());
    }
    let mut out = Vec::new();
    for sentence in sentences(text) {
        let body = without_trailing(sentence);
        let tail = &sentence[body.len()..];
        out.push(match register {
            Register::Polite => format!("{}{tail}", polite_form(body, tail.contains('?'))),
            Register::Casual if !polite_end(body) || noun_yo(body) => sentence.to_owned(),
            Register::Casual => format!("{}{tail}", to_casual(body)?),
        });
    }
    let out = out.join(" ");
    (register == Register::Polite || !deference(&out)).then_some(out)
}

/// `COPY_SIMILARITY`: at or above it a text restates a sent message.
const COPY_SIMILARITY: f64 = 0.6;
/// `COPY_MIN_UNITS`: shorter texts are judged against the latest sent message only.
const COPY_MIN_UNITS: usize = 14;
/// `COPY_MAX_UNITS`: a text is compared on its first units only.
const COPY_MAX_UNITS: usize = 400;

fn cjk_unit(c: char) -> bool {
    hangul(c)
        || matches!(c, '\u{3040}'..='\u{30FF}' | '\u{31F0}'..='\u{31FF}' | '\u{FF66}'..='\u{FF9F}')
        || matches!(c, '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' | '\u{20000}'..='\u{2FA1F}')
}

/// `COPY_UNIT`: each Hangul, Han or kana character, and each run of ASCII letters or digits, lowercase.
fn units(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut run = String::new();
    for c in text.chars().flat_map(char::to_lowercase) {
        if out.len() >= COPY_MAX_UNITS {
            break;
        }
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            run.push(c);
            continue;
        }
        if !run.is_empty() {
            out.push(std::mem::take(&mut run));
        }
        if cjk_unit(c) {
            out.push(c.to_string());
        }
    }
    if !run.is_empty() {
        out.push(run);
    }
    out.truncate(COPY_MAX_UNITS);
    out
}

/// `SentMessages`: what the user already sent, to catch a candidate that restates one (F1 of a weighted longest common
/// subsequence of units, each weighted by its rarity across the sent messages). A message of several requests is
/// compared whole and request by request ([`request_parts`]).
pub(super) struct SentMessages {
    /// Each sent message whole, then its parts when it has several, oldest first.
    sent: Vec<Vec<Vec<String>>>,
    weights: UnitWeights,
}

impl SentMessages {
    /// `texts`: what the user typed, oldest first.
    pub fn new<'a>(texts: impl IntoIterator<Item = &'a str>) -> Self {
        let sent: Vec<Vec<Vec<String>>> = texts
            .into_iter()
            .map(|text| {
                let parts = request_parts(text, false);
                let mut all = vec![units(text)];
                if parts.len() > 1 {
                    all.extend(parts.iter().map(|part| units(part)));
                }
                all
            })
            .collect();
        let weights = UnitWeights::new(sent.iter().map(|message| message[0].as_slice()));
        Self { sent, weights }
    }

    /// The text restates the latest sent message, or, from [`COPY_MIN_UNITS`] units on, any sent message.
    pub fn is_copy(&self, text: &str) -> bool {
        let units = units(text);
        let Some((latest, earlier)) = self.sent.split_last() else {
            return false;
        };
        if units.is_empty() {
            return false;
        }
        let restates = |message: &Vec<Vec<String>>| {
            message
                .iter()
                .any(|part| self.weights.similarity(&units, part) >= COPY_SIMILARITY)
        };
        restates(latest) || (units.len() >= COPY_MIN_UNITS && earlier.iter().any(restates))
    }
}

/// `UnitWeights`: units weighted by their rarity across the documents (inverse document frequency).
struct UnitWeights {
    weight: std::collections::HashMap<String, f64>,
    unseen: f64,
}

impl UnitWeights {
    fn new<'a>(documents: impl IntoIterator<Item = &'a [String]>) -> Self {
        let mut counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        let mut total = 2usize;
        for document in documents {
            total += 1;
            let unique: std::collections::HashSet<&str> =
                document.iter().map(String::as_str).collect();
            for unit in unique {
                *counts.entry(unit).or_default() += 1;
            }
        }
        let total = total as f64;
        let weight = counts
            .into_iter()
            .map(|(unit, count)| (unit.to_owned(), (total / (1.0 + count as f64)).ln()))
            .collect();
        Self {
            weight,
            unseen: total.ln(),
        }
    }

    /// F1 of the weighted longest common subsequence: 0 (nothing in common) … 1 (the same units in the same order).
    fn similarity(&self, a: &[String], b: &[String]) -> f64 {
        if a.is_empty() || b.is_empty() {
            return 0.0;
        }
        let weight = |unit: &str| self.weight.get(unit).copied().unwrap_or(self.unseen);
        // Reuse a single row. Until overwritten, row[j] is the previous row's value.
        let mut row = vec![0.0f64; b.len() + 1];
        for unit in a {
            let gain = weight(unit);
            let mut diagonal = 0.0;
            for j in 1..=b.len() {
                let above = row[j];
                row[j] = if *unit == b[j - 1] {
                    diagonal + gain
                } else {
                    above.max(row[j - 1])
                };
                diagonal = above;
            }
        }
        let total: f64 = a.iter().chain(b).map(|unit| weight(unit)).sum();
        if total == 0.0 {
            0.0
        } else {
            2.0 * row[b.len()] / total
        }
    }
}

/// `requestParts`: a text's separate requests or statements: its lines (list markers and heading marks off) and
/// sentences, and with `clauses` also the parts between commas and semicolons.
pub(super) fn request_parts(text: &str, clauses: bool) -> Vec<String> {
    let mut parts = Vec::new();
    for line in text.lines() {
        let body = without_list_marker(line.trim());
        let body = body.trim_start_matches('#').trim_start();
        let mut sentence = String::new();
        let mut chars = body.chars().peekable();
        let mut sentences = Vec::new();
        while let Some(c) = chars.next() {
            sentence.push(c);
            let ends = matches!(c, '。' | '！' | '？')
                || (matches!(c, '.' | '!' | '?')
                    && chars.peek().is_some_and(|n| n.is_whitespace()));
            if ends {
                sentences.push(std::mem::take(&mut sentence));
            }
        }
        sentences.push(sentence);
        for sentence in sentences {
            let pieces: Vec<&str> = if clauses {
                sentence.split([',', ';', '，', '；', '、']).collect()
            } else {
                vec![sentence.as_str()]
            };
            for piece in pieces {
                let piece = piece.trim();
                if !piece.is_empty() {
                    parts.push(piece.to_owned());
                }
            }
        }
    }
    parts
}

/// `LIST_MARKER` off a line: "1. ", "2) ", "- ", "* ", "• ".
fn without_list_marker(line: &str) -> &str {
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    let rest = if (1..=2).contains(&digits) && line[digits..].starts_with(['.', ')']) {
        &line[digits + 1..]
    } else if line.starts_with(['-', '*', '•']) {
        &line[line.chars().next().map_or(0, char::len_utf8)..]
    } else {
        return line;
    };
    if rest.starts_with(char::is_whitespace) {
        rest.trim_start()
    } else {
        line
    }
}

/// `WORK_MIN_UNITS`: a shorter candidate is never judged against the work in hand.
pub(super) const WORK_MIN_UNITS: usize = 6;

/// `WorkInHand`: work asked for, under way or done that the user's own messages do not show, to catch a candidate
/// asking for it again (similar to one of its parts, from [`WORK_MIN_UNITS`] units on).
pub(super) struct WorkInHand {
    parts: Vec<Vec<String>>,
    weights: UnitWeights,
}

impl WorkInHand {
    pub fn new<'a>(work: &[String], sent: impl IntoIterator<Item = &'a str>) -> Self {
        let parts = work
            .iter()
            .flat_map(|text| request_parts(text, true))
            .map(|part| units(&part))
            .filter(|units| !units.is_empty())
            .collect();
        let documents: Vec<Vec<String>> = sent
            .into_iter()
            .map(units)
            .chain(work.iter().map(|text| units(text)))
            .collect();
        let weights = UnitWeights::new(documents.iter().map(Vec::as_slice));
        Self { parts, weights }
    }

    pub fn has(&self, text: &str) -> bool {
        let units = units(text);
        units.len() >= WORK_MIN_UNITS
            && self
                .parts
                .iter()
                .any(|part| self.weights.similarity(&units, part) >= COPY_SIMILARITY)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_ends_in_one_register_or_none() {
        for text in [
            "배포해줘",
            "중복된 표현임",
            "없어도될꺼같음",
            "그렇게 해놔",
            "응",
            "좋을듯 ㅋㅋ",
            "이거 맞아?!",
            "했다",
            "롤백하면 어떤 점이 달라져?",
            "v0.31.0 설치 링크 어디야",
        ] {
            assert_eq!(register_of(text), Some(Register::Casual), "{text}");
        }
        for text in [
            "배포해 주세요",
            "이거 확인해줄래요?",
            "롤백해도 되나요?",
            "좋네요 😊",
            "테스트를 실행했습니다.",
            "이게 맞습니까?",
            "그렇게 하면 되죠?",
        ] {
            assert_eq!(register_of(text), Some(Register::Polite), "{text}");
        }
        for text in [
            "https://github.com/morluto/rea",
            "ok",
            "작업현황 디자인 개선",
            "확인 필요",
            "",
            "ㅋㅋ",
        ] {
            assert_eq!(register_of(text), None, "{text}");
        }
        assert_eq!(
            majority(["배포해 주세요", "고마워요", "이거 왜 이런가요?", "이미지"]),
            Some(Register::Polite)
        );
        assert_eq!(majority(["배포해줘", "배포해 주세요"]), None);
    }

    #[test]
    fn a_casual_users_polite_candidates_become_banmal_by_listed_endings_only() {
        for (polite, casual) in [
            (
                "Windows에서 빈 화면이면 v0.31.0으로 롤백해도 되나요?",
                "Windows에서 빈 화면이면 v0.31.0으로 롤백해도 돼?",
            ),
            (
                "WinBlank 결과 나오면 바로 알려주세요",
                "WinBlank 결과 나오면 바로 알려줘",
            ),
            (
                "작업 현황판 캡처 다시 확인해줄래요?",
                "작업 현황판 캡처 다시 확인해줄래?",
            ),
            ("테스트 다시 돌려 주세요.", "테스트 다시 돌려 줘."),
            ("이거 먼저 할까요?", "이거 먼저 할까?"),
            ("로그 있나요?", "로그 있나?"),
            ("이 방향 좋네요", "이 방향 좋네"),
            ("그럼 커밋해요", "그럼 커밋해"),
            ("다 끝났죠?", "다 끝났지?"),
            ("알겠어요. 배포해 주세요", "알겠어. 배포해 줘"),
        ] {
            assert_eq!(
                match_register(polite, Some(Register::Casual)).as_deref(),
                Some(casual),
                "{polite}"
            );
        }
        for text in [
            "테스트 결과를 확인했습니다",
            "이게 원인인가요? 아니면 설정 문제예요?",
            "로그 확인해 보세요",
            "알려주실래요?",
            "확인해 주실 수 있나요?",
            "제가 직접 확인할게요",
            "원인이 뭐예요?",
        ] {
            assert_eq!(match_register(text, Some(Register::Casual)), None, "{text}");
        }
        for text in [
            "배포해줘",
            "다시 시도해봐",
            "확인 필요",
            "작업현황 개선",
            "run the tests",
            "다시 해줘",
        ] {
            assert_eq!(
                match_register(text, Some(Register::Casual)).as_deref(),
                Some(text)
            );
        }
        assert_eq!(
            match_register("롤백해도 되나요?", None).as_deref(),
            Some("롤백해도 되나요?")
        );
    }

    #[test]
    fn a_polite_user_is_never_pushed_to_banmal() {
        for (casual, polite) in [
            ("로그 보여줘", "로그 보여주세요"),
            ("다시 확인해 줘", "다시 확인해 주세요"),
            ("이거 배포해도 돼?", "이거 배포해도 돼요?"),
            ("캡처 다시 볼래?", "캡처 다시 볼래요?"),
            ("먼저 할까?", "먼저 할까요?"),
            ("다 끝난 거지?", "다 끝난 거죠?"),
        ] {
            assert_eq!(
                match_register(casual, Some(Register::Polite)).as_deref(),
                Some(polite)
            );
        }
        for text in [
            "배포해 주세요",
            "롤백해도 되나요?",
            "미래",
            "깨진 이미지",
            "더 순환해",
            "버그 있음",
        ] {
            assert_eq!(
                match_register(text, Some(Register::Polite)).as_deref(),
                Some(text)
            );
        }
    }

    const SENT_BEFORE: [&str; 15] = [
        "배포해줘",
        "작업현황에 2개 작업중 이런 표시는 지워줄래 어차피 밑에 나오잖아 중복된 표현임",
        "또 존대말 나오네",
        "빌드시간,최적화,릴리즈시간 전부 개선해",
        "WinBlank 수정 커밋하면 v0.32.2 바로 배포해줘",
        "다 끝나면 배포해",
        "응 좋아 끝나면 캡처 보여줘",
        "모드가 이렇게 있잖아 여기서 자동으로 스스로 판단해서 사용하는 모드가 있나?",
        "루프,바이브,모델풀은 자동모드에서 빼야할꺼같고 계획,목표만 자동모드 넣으면될듯?",
        "모드를 추가할것은 없나? 모델풀은 삭제해야할꺼 같고",
        "그리고 윈도우버전에서는 추가지시가 즉시 안들어감 지금 대기열에 걸려있음",
        "작업현황에 나온 사용한도 표시 모습이 보기좋은데 설정에 있는 계정목록에도 적용해줄래",
        "파일 및 폴더 구조 개선 그리고 리팩토링 필요하면 제대로 진행해줘 병렬로",
        "그리고 지금 작업중인데 버튼이 작업중 버튼이 아니네 (보내기 버튼)",
        "채팅 입력창에 뭔가 효과를 줘서 작업중이라는 느낌을 주면 좋을꺼같음",
    ];

    #[test]
    fn restatements_of_sent_messages_are_caught_and_new_requests_kept() {
        let sent = SentMessages::new(SENT_BEFORE);
        for text in [
            "모드 추가할 건 없어? 모델풀은 지워야 할 것 같고",
            "윈도우 버전에서 추가 지시가 바로 안 들어가는데 지금 대기열에 걸려 있어",
            "윈도우 버전에서 추가 지시가 바로 안 들어가고 대기열에 걸려 있는 문제 먼저 고쳐줘",
            "작업 현황에 나온 사용한도 표시를 설정의 계정 목록에도 적용해 줘",
            "채팅 입력창에 뭔가 효과를 줘서 작업중이라는 느낌을 주면 좋을꺼같음",
        ] {
            assert!(sent.is_copy(text), "{text}");
        }
        for text in [
            "입력창 효과는 어떤 후보가 좋을지 캡처로 비교해서 보여줘",
            "리팩토링 계획 1단계부터 바로 진행해줘",
            "ComposerLive 끝나면 캡처로 보여줘",
            "WinBlank 결과 나오면 바로 알려줘",
            "Windows에서 Ctrl+Enter로 추가 지시 되는지 확인해줘",
            "배포해줘",
            "이 작업 끝나면 바로 배포해줘",
        ] {
            assert!(!sent.is_copy(text), "{text}");
        }
        let latest = SentMessages::new(SENT_BEFORE.iter().copied().chain(["배포해줘"]));
        assert!(latest.is_copy("배포해줘"));
        assert!(latest.is_copy("배포해 줘!"));
        assert!(!SentMessages::new([]).is_copy("배포해줘"));
    }

    #[test]
    fn one_request_out_of_a_message_of_several_is_a_restatement() {
        let several = "엔딩 화면 이렇게 고쳐줘\n1. 엔딩 로고는 정중앙에 깔끔하게 배치해줘\n2. 모바일 화면 미리보기도 같이 뽑아줘\n3. 배경음 볼륨은 조금 줄여줘";
        assert_eq!(request_parts(several, false).len(), 4);
        assert!(
            SentMessages::new(["인트로 고쳐줘", several]).is_copy("모바일 화면 미리보기도 뽑아줘")
        );
        let older = SentMessages::new([several, "좋아"]);
        assert!(older.is_copy("엔딩 로고를 정중앙에 깔끔하게 배치해줘"));
        assert!(!older.is_copy("엔딩 화면 전환 효과도 넣어줘"));
        assert_eq!(
            request_parts("로고는 배치했고, 미리보기도 뽑았어요. 끝!", true),
            vec!["로고는 배치했고", "미리보기도 뽑았어요.", "끝!"]
        );
    }
}
