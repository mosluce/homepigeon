//! Markdown to plain text, and splitting text to LINE's limits.
//!
//! LINE counts UTF-16 code units, so an emoji can count as many characters.

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use unicode_segmentation::UnicodeSegmentation;

/// Longest text message.
pub const MAX_TEXT: usize = 5000;
/// Most messages in one reply.
pub const MAX_MESSAGES: usize = 5;

pub fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Pages leave room for a note and for a message with buttons.
pub fn paginate(markdown: &str) -> Vec<String> {
    let text = to_plain_text(markdown);
    split(&text, MAX_TEXT)
        .chunks(MAX_MESSAGES - 2)
        .map(|parts| parts.concat().trim_end().to_string())
        .filter(|page| !page.trim().is_empty())
        .collect()
}

/// Splits without losing anything: the parts joined give `text` again. Prefers
/// line breaks, then other white space, and never cuts inside a character that
/// is made of several code points, such as a family emoji.
pub fn split(mut text: &str, limit: usize) -> Vec<&str> {
    let mut parts = Vec::new();
    while !text.is_empty() {
        let (part, rest) = text.split_at(cut(text, limit));
        parts.push(part);
        text = rest;
    }
    parts
}

/// Byte length of the first part.
fn cut(text: &str, limit: usize) -> usize {
    let (mut used, mut line, mut space) = (0, 0, 0);
    for (start, grapheme) in text.grapheme_indices(true) {
        let end = start + grapheme.len();
        let size = units(grapheme);
        if used + size > limit {
            // An early line break would waste most of the message.
            return if line > start / 2 {
                line
            } else if space > 0 {
                space
            } else if start > 0 {
                start
            } else {
                // One enormous grapheme: fall back to whole code points.
                fitting_chars(text, limit)
            };
        }
        used += size;
        if grapheme.ends_with('\n') {
            line = end;
        }
        if grapheme.chars().all(char::is_whitespace) {
            space = end;
        }
    }
    text.len()
}

fn fitting_chars(text: &str, limit: usize) -> usize {
    let mut used = 0;
    text.char_indices()
        .find(|(_, c)| {
            used += c.len_utf16();
            used > limit
        })
        .map_or(text.len(), |(start, _)| start)
}

/// Removes Markdown syntax that LINE would show literally. Code and URLs stay
/// exactly as written.
pub fn to_plain_text(markdown: &str) -> String {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let (markdown, urls) = hide_urls(markdown);
    let mut writer = Writer::default();
    for event in Parser::new_ext(&markdown, options) {
        writer.event(event);
    }
    let mut text = writer.out.trim_end().to_string();
    for (i, url) in urls.iter().enumerate() {
        text = text.replace(&placeholder(i), url);
    }
    text
}

/// A private-use character, which has no meaning in Markdown.
const MARK: char = '\u{E000}';

fn placeholder(i: usize) -> String {
    format!("{MARK}{i}{MARK}")
}

/// Replaces bare URLs by placeholders, because the parser would take a `*` or
/// `_` inside them for emphasis.
fn hide_urls(markdown: &str) -> (String, Vec<&str>) {
    let mut urls: Vec<&str> = Vec::new();
    if markdown.contains(MARK) {
        return (markdown.to_string(), urls);
    }
    let mut out = String::with_capacity(markdown.len());
    let mut rest = markdown;
    while let Some(start) = ["https://", "http://"]
        .iter()
        .filter_map(|scheme| rest.find(scheme))
        .min()
    {
        let (before, from_url) = rest.split_at(start);
        out.push_str(before);
        let mut open = 0;
        let end = from_url
            .find(|c: char| match c {
                '(' => {
                    open += 1;
                    false
                }
                // Closes the link that contains the URL.
                ')' if open == 0 => true,
                ')' => {
                    open -= 1;
                    false
                }
                _ => {
                    c.is_whitespace() || "<>\"`|[]\\。，、；：！？（）「」『』【】《》".contains(c)
                }
            })
            .unwrap_or(from_url.len());
        // Chinese text often continues right after bold text, without a space.
        let end = from_url[..end].find("**").unwrap_or(end);
        // Emphasis around the URL ends with these.
        let url = from_url[..end].trim_end_matches(['*', '_', '~']);
        if before.ends_with('<') {
            // Already protected by the autolink syntax.
            out.push_str(url);
        } else {
            let i = urls.iter().position(|u| *u == url).unwrap_or_else(|| {
                urls.push(url);
                urls.len() - 1
            });
            out.push_str(&placeholder(i));
        }
        rest = &from_url[url.len()..];
    }
    out.push_str(rest);
    (out, urls)
}

#[derive(Default)]
struct Writer {
    out: String,
    /// Next number for ordered lists, `None` for bullets.
    lists: Vec<Option<u64>>,
    quotes: usize,
    /// Target and start of the label of open links and images.
    links: Vec<(String, usize)>,
    first_cell: bool,
}

impl Writer {
    fn event(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) | Event::Code(text) | Event::Html(text) | Event::InlineHtml(text) => {
                self.text(&text);
            }
            Event::SoftBreak | Event::HardBreak => self.new_line(),
            Event::Rule => {
                self.block();
                self.out.push_str("──────────");
            }
            Event::TaskListMarker(done) => self.out.push_str(if done { "☑ " } else { "☐ " }),
            Event::InlineMath(text) | Event::DisplayMath(text) => self.text(&text),
            Event::FootnoteReference(name) => self.text(&format!("[{name}]")),
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph if self.at_item_start() => {}
            Tag::Paragraph
            | Tag::Heading { .. }
            | Tag::CodeBlock(_)
            | Tag::HtmlBlock
            | Tag::Table(_) => self.block(),
            Tag::BlockQuote(_) => {
                self.block();
                self.quotes += 1;
                self.out.push_str("> ");
            }
            Tag::List(first) => {
                if self.lists.is_empty() {
                    self.block();
                }
                self.lists.push(first);
            }
            Tag::Item => {
                if !self.out.is_empty() && !self.out.ends_with('\n') && !self.at_quote_start() {
                    self.out.push('\n');
                    self.quote_prefix();
                }
                self.out
                    .push_str(&"  ".repeat(self.lists.len().saturating_sub(1)));
                match self.lists.last_mut() {
                    Some(Some(number)) => {
                        self.out.push_str(&format!("{number}. "));
                        *number += 1;
                    }
                    _ => self.out.push_str("• "),
                }
            }
            Tag::TableHead => self.first_cell = true,
            Tag::TableRow => {
                self.new_line();
                self.first_cell = true;
            }
            Tag::TableCell => {
                if !std::mem::take(&mut self.first_cell) {
                    self.out.push_str(" | ");
                }
            }
            Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } => {
                self.links.push((dest_url.to_string(), self.out.len()));
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::List(_) => {
                self.lists.pop();
            }
            TagEnd::BlockQuote(_) => self.quotes -= 1,
            TagEnd::CodeBlock | TagEnd::HtmlBlock => {
                let end = self.out.trim_end_matches('\n').len();
                self.out.truncate(end);
            }
            TagEnd::Link | TagEnd::Image => {
                let (url, start) = self.links.pop().expect("opened before");
                let label = &self.out[start..];
                if label.is_empty() {
                    self.out.push_str(&url);
                } else if label != url && format!("mailto:{label}") != url {
                    self.out.push_str(&format!(" ({url})"));
                }
            }
            _ => {}
        }
    }

    fn text(&mut self, text: &str) {
        if self.quotes == 0 {
            self.out.push_str(text);
            return;
        }
        for (i, line) in text.split('\n').enumerate() {
            if i > 0 {
                self.new_line();
            }
            self.out.push_str(line);
        }
    }

    fn new_line(&mut self) {
        self.out.push('\n');
        self.quote_prefix();
        if !self.lists.is_empty() {
            self.out.push_str(&"  ".repeat(self.lists.len()));
        }
    }

    fn quote_prefix(&mut self) {
        self.out.push_str(&"> ".repeat(self.quotes));
    }

    /// Starts a block after an empty line.
    fn block(&mut self) {
        if self.out.is_empty() || self.at_quote_start() {
            return;
        }
        let end = self.out.trim_end_matches(['\n', ' ']).len();
        self.out.truncate(end);
        self.out.push('\n');
        self.new_line();
    }

    fn at_quote_start(&self) -> bool {
        self.quotes > 0 && self.out.ends_with("> ")
    }

    fn at_item_start(&self) -> bool {
        let line = self.out.rsplit('\n').next().unwrap_or_default();
        !self.lists.is_empty() && (line.ends_with("• ") || line.ends_with(". "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(markdown: &str, expected: &str) {
        assert_eq!(to_plain_text(markdown), expected, "from {markdown:?}");
    }

    #[test]
    fn markdown_syntax_is_removed() {
        check(
            "# 標題\n\n**重點**與*強調*，~~刪除~~\n下一行",
            "標題\n\n重點與強調，刪除\n下一行",
        );
        check("a\n\n---\n\nb", "a\n\n──────────\n\nb");
        check("> 引用\n> 第二行\n\n之後", "> 引用\n> 第二行\n\n之後");
    }

    #[test]
    fn lists_stay_readable() {
        check(
            "前言\n\n- 一\n- 二\n  - 子項\n- 三",
            "前言\n\n• 一\n• 二\n  • 子項\n• 三",
        );
        check("3. c\n4. d", "3. c\n4. d");
        check("- 一\n\n- 二", "• 一\n• 二");
        check("- [x] 完成\n- [ ] 未完成", "• ☑ 完成\n• ☐ 未完成");
        check("- 一\n\n之後", "• 一\n\n之後");
    }

    #[test]
    fn tables_become_rows() {
        check(
            "| 名稱 | 值 |\n|---|---|\n| a | 1 |\n| b | 2 |\n\n之後",
            "名稱 | 值\na | 1\nb | 2\n\n之後",
        );
    }

    #[test]
    fn code_is_verbatim() {
        check(
            "執行：\n\n```sh\nls *.rs | grep __init__\n\n  # **保留**\n```\n\n用 `a_b_c` 與 `<T>`",
            "執行：\n\nls *.rs | grep __init__\n\n  # **保留**\n\n用 a_b_c 與 <T>",
        );
        check(
            "snake_case_name 與 2 * 3 * 4",
            "snake_case_name 與 2 * 3 * 4",
        );
    }

    #[test]
    fn urls_are_kept() {
        let url = "https://example.com/a_b?q=1&r=*x*_y_";
        check(url, url);
        check(&format!("<{url}>"), url);
        check(&format!("[文件]({url})"), &format!("文件 ({url})"));
        check("![圖](https://e.com/x.png)", "圖 (https://e.com/x.png)");
        check("[https://e.com](https://e.com)", "https://e.com");
        check("**https://e.com/a_b_c**。", "https://e.com/a_b_c。");
        check(
            "（見 https://e.com/中文_a_）",
            "（見 https://e.com/中文_a_）",
        );
        check(
            "https://e.com/x_(y)_z 與 http://e.com",
            "https://e.com/x_(y)_z 與 http://e.com",
        );
        check("`curl https://e.com/*a*`", "curl https://e.com/*a*");
        check(
            "| u |\n|---|\n| https://e.com/_a_ |",
            "u\nhttps://e.com/_a_",
        );
        let many: Vec<_> = (0..12).map(|i| format!("https://e.com/{i}")).collect();
        check(&many.join(" "), &many.join(" "));
    }

    #[test]
    fn splitting_loses_nothing_and_respects_the_limit() {
        let family = "👨‍👩‍👧‍👦";
        let samples = [
            "中文".repeat(40),
            family.repeat(20),
            format!("{}{family}尾", "a".repeat(9)),
            "word ".repeat(40),
            "短行\n".repeat(30),
            format!("a\n{}", "b".repeat(50)),
            format!("\r\n\r\n{}", "🇹🇼".repeat(20)),
        ];
        for text in &samples {
            for limit in [11, 12, 20, 33] {
                let parts = split(text, limit);
                assert_eq!(parts.concat(), *text);
                for part in &parts {
                    assert!(units(part) <= limit, "{part:?}");
                }
                let whole: Vec<_> = text.graphemes(true).collect();
                let cut: Vec<_> = parts.iter().flat_map(|p| p.graphemes(true)).collect();
                assert_eq!(cut, whole, "a character was cut");
            }
        }
        assert!(split("", 10).is_empty());
    }

    #[test]
    fn splitting_prefers_natural_breaks() {
        assert_eq!(split("one two\nthree", 10), ["one two\n", "three"]);
        assert_eq!(split("one two three", 10), ["one two ", "three"]);
        let url = "https://e.com/abc";
        assert_eq!(split(&format!("see {url}"), 18), ["see ", url]);
    }

    #[test]
    fn a_character_longer_than_a_message_still_makes_progress() {
        let zalgo = format!("a{}", "\u{0301}".repeat(30));
        let parts = split(&zalgo, 10);
        assert_eq!(parts.concat(), zalgo);
        assert!(parts.iter().all(|p| units(p) <= 10));
    }

    #[test]
    fn pages_hold_the_whole_reply() {
        assert_eq!(paginate("**短**"), ["短"]);
        assert!(paginate("  \n").is_empty());
        let long = "一行文字\n\n".repeat(9_000);
        let pages = paginate(&long);
        assert!(pages.len() > 1);
        let characters: usize = pages.iter().map(|p| p.matches('字').count()).sum();
        assert_eq!(characters, 9_000);
    }
}
