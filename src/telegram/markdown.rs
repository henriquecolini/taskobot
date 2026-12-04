//! Claude writes Markdown. Telegram understands a small set of HTML tags, so this converts one into
//! the other. The writer's line breaks are kept, because chat messages are laid out by hand.

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

use super::render::escape;

#[derive(Default)]
struct Writer<'a> {
    source: &'a str,
    html: String,
    /// The next number of each open list, `None` for bullets.
    lists: Vec<Option<u64>>,
    /// Open links: where their text starts, and their address.
    links: Vec<(usize, String)>,
    bold: usize,
    quotes: usize,
    /// A list marker was just written, so what follows stays on its line.
    marked: bool,
    cells: usize,
}

impl Writer<'_> {
    /// Starts a new line for a block that begins at `offset`, with a blank line if the source had one.
    fn block(&mut self, offset: usize) {
        if std::mem::take(&mut self.marked) || self.html.is_empty() {
            return;
        }
        let before = self.source[..offset].trim_end_matches([' ', '\t', '>']);
        let wanted = if before.ends_with("\n\n") { 2 } else { 1 };
        let present = self.html.len() - self.html.trim_end_matches('\n').len();
        for _ in present..wanted {
            self.html.push('\n');
        }
    }

    fn open_bold(&mut self) {
        if self.bold == 0 {
            self.html.push_str("<b>");
        }
        self.bold += 1;
    }

    fn close_bold(&mut self) {
        self.bold -= 1;
        if self.bold == 0 {
            self.html.push_str("</b>");
        }
    }

    fn start(&mut self, tag: Tag, offset: usize) {
        match tag {
            Tag::Paragraph | Tag::HtmlBlock | Tag::Table(_) => self.block(offset),
            Tag::Heading { .. } => {
                self.block(offset);
                self.open_bold();
            }
            Tag::BlockQuote(_) => {
                self.block(offset);
                if self.quotes == 0 {
                    self.html.push_str("<blockquote>");
                    self.marked = true;
                }
                self.quotes += 1;
            }
            Tag::CodeBlock(_) => {
                self.block(offset);
                self.html.push_str("<pre>");
            }
            Tag::List(first) => self.lists.push(first),
            Tag::Item => {
                self.marked = false;
                self.block(offset);
                let depth = self.lists.len().saturating_sub(1);
                self.html.push_str(&"  ".repeat(depth));
                match self.lists.last_mut() {
                    Some(Some(number)) => {
                        self.html.push_str(&format!("{number}. "));
                        *number += 1;
                    }
                    _ => self.html.push_str("• "),
                }
                self.marked = true;
            }
            Tag::TableHead => {
                self.cells = 0;
                self.block(offset);
                self.open_bold();
            }
            Tag::TableRow => {
                self.cells = 0;
                self.block(offset);
            }
            Tag::TableCell => {
                if self.cells > 0 {
                    self.html.push_str(" | ");
                }
                self.cells += 1;
            }
            Tag::Strong => self.open_bold(),
            Tag::Emphasis => self.html.push_str("<i>"),
            Tag::Strikethrough => self.html.push_str("<s>"),
            Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } => {
                self.links.push((self.html.len(), dest_url.to_string()));
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Heading(_) | TagEnd::TableHead | TagEnd::Strong => self.close_bold(),
            TagEnd::BlockQuote(_) => {
                self.quotes -= 1;
                if self.quotes == 0 {
                    self.html.push_str("</blockquote>");
                }
            }
            TagEnd::CodeBlock => {
                let trimmed = self.html.trim_end_matches('\n').len();
                self.html.truncate(trimmed);
                self.html.push_str("</pre>");
            }
            TagEnd::List(_) => {
                self.lists.pop();
            }
            TagEnd::Item => self.marked = false,
            TagEnd::Emphasis => self.html.push_str("</i>"),
            TagEnd::Strikethrough => self.html.push_str("</s>"),
            TagEnd::Link | TagEnd::Image => {
                // The address is always shown: link text must not be able to disguise where it leads.
                let Some((start, url)) = self.links.pop() else {
                    return;
                };
                let url = escape(url.strip_prefix("mailto:").unwrap_or(&url));
                let text = &self.html[start..];
                if text.is_empty() {
                    self.html.push_str(&url);
                } else if text != url {
                    self.html.push_str(&format!(" ({url})"));
                }
            }
            _ => {}
        }
    }
}

pub fn to_html(source: &str) -> String {
    let options = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    let mut w = Writer {
        source,
        ..Default::default()
    };
    for (event, range) in Parser::new_ext(source, options).into_offset_iter() {
        match event {
            Event::Start(tag) => w.start(tag, range.start),
            Event::End(tag) => w.end(tag),
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                w.marked = false;
                w.html.push_str(&escape(&text));
            }
            Event::Code(code) => {
                w.marked = false;
                w.html.push_str(&format!("<code>{}</code>", escape(&code)));
            }
            Event::SoftBreak | Event::HardBreak => w.html.push('\n'),
            Event::Rule => {
                w.block(range.start);
                w.html.push_str("———");
            }
            Event::TaskListMarker(done) => w.html.push_str(if done { "☑ " } else { "☐ " }),
            _ => {}
        }
    }
    w.html.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::to_html;

    #[test]
    fn common_chat_formatting() {
        assert_eq!(
            to_html("**Friday** is *free*, ~~Thursday~~ too."),
            "<b>Friday</b> is <i>free</i>, <s>Thursday</s> too."
        );
        assert_eq!(
            to_html("Your day:\n- **9:00** Dentist\n- 14:00 Review\n\nEnjoy!"),
            "Your day:\n• <b>9:00</b> Dentist\n• 14:00 Review\n\nEnjoy!"
        );
        assert_eq!(to_html("3. three\n4. four"), "3. three\n4. four");
        assert_eq!(to_html("- a\n  - b\n- c"), "• a\n  • b\n• c");
        assert_eq!(to_html("- a\n\n- b"), "• a\n\n• b");
        assert_eq!(to_html("## Today\nNothing."), "<b>Today</b>\nNothing.");
        assert_eq!(to_html("## **Today**"), "<b>Today</b>");
        assert_eq!(
            to_html("line one\nline two\n\nnew paragraph"),
            "line one\nline two\n\nnew paragraph"
        );
        assert_eq!(
            to_html("run `a < b`:\n```\nx & y\n```"),
            "run <code>a &lt; b</code>:\n<pre>x &amp; y</pre>"
        );
        assert_eq!(to_html("> quoted\n> more"), "<blockquote>quoted\nmore</blockquote>");
        assert_eq!(to_html("| a | b |\n|---|---|\n| 1 | 2 |"), "<b>a | b</b>\n1 | 2");
    }

    #[test]
    fn plain_text_stays_as_written() {
        for text in [
            "5 * 3 = 15",
            "file_name_here",
            "#hashtag",
            "a * lone asterisk",
            "Bom dia! 🌞",
        ] {
            assert_eq!(to_html(text), text);
        }
        assert_eq!(to_html("<script> & co"), "&lt;script&gt; &amp; co");
        assert_eq!(to_html("\\*not italic\\*"), "*not italic*");
    }

    #[test]
    fn links_cannot_hide_their_address() {
        assert_eq!(
            to_html("[your bank](https://evil.example/?q=1&r=2)"),
            "your bank (https://evil.example/?q=1&amp;r=2)"
        );
        assert_eq!(to_html("<https://example.com>"), "https://example.com");
        assert_eq!(
            to_html("![chart](https://x.example/c.png)"),
            "chart (https://x.example/c.png)"
        );
    }
}
