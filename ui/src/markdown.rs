//! Markdown to Leptos elements, close to how agent CLIs render it. The text is untrusted: raw HTML
//! is shown as text, only http(s) links become links, and images show their alt text.

use leptos::prelude::*;
use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Text(String),
    Code(String),
    Break,
    Rule,
    El(El, Vec<Node>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum El {
    Paragraph,
    Heading(u8),
    Quote,
    CodeBlock,
    List(Option<u64>),
    Item,
    Emphasis,
    Strong,
    Strike,
    Link(String),
    Image,
    Table,
    TableHead,
    TableRow,
    TableCell { header: bool },
    Other,
}

pub fn parse(markdown: &str) -> Vec<Node> {
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut stack: Vec<(El, Vec<Node>)> = vec![(El::Other, Vec::new())];
    let mut in_head = false;
    for event in Parser::new_ext(markdown, options) {
        match event {
            Event::Start(tag) => {
                let el = match tag {
                    Tag::Paragraph => El::Paragraph,
                    Tag::Heading { level, .. } => El::Heading(heading_level(level)),
                    Tag::BlockQuote(_) => El::Quote,
                    Tag::CodeBlock(_) => El::CodeBlock,
                    Tag::List(start) => El::List(start),
                    Tag::Item => El::Item,
                    Tag::Emphasis => El::Emphasis,
                    Tag::Strong => El::Strong,
                    Tag::Strikethrough => El::Strike,
                    Tag::Link { dest_url, .. } => El::Link(dest_url.to_string()),
                    Tag::Image { .. } => El::Image,
                    Tag::Table(_) => El::Table,
                    Tag::TableHead => {
                        in_head = true;
                        El::TableHead
                    }
                    Tag::TableRow => El::TableRow,
                    Tag::TableCell => El::TableCell { header: in_head },
                    _ => El::Other,
                };
                stack.push((el, Vec::new()));
            }
            Event::End(end) => {
                if end == TagEnd::TableHead {
                    in_head = false;
                }
                if stack.len() > 1 {
                    let (el, children) = stack.pop().expect("stack has a root");
                    push(&mut stack, Node::El(el, children));
                }
            }
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => push(&mut stack, Node::Text(text.into_string())),
            Event::Code(code) => push(&mut stack, Node::Code(code.into_string())),
            Event::SoftBreak => push(&mut stack, Node::Text(" ".into())),
            Event::HardBreak => push(&mut stack, Node::Break),
            Event::Rule => push(&mut stack, Node::Rule),
            Event::TaskListMarker(done) => push(&mut stack, Node::Text(if done { "☒ " } else { "☐ " }.into())),
            _ => {}
        }
    }
    while stack.len() > 1 {
        let (el, children) = stack.pop().expect("stack has a root");
        push(&mut stack, Node::El(el, children));
    }
    stack.pop().map(|(_, children)| children).unwrap_or_default()
}

fn push(stack: &mut [(El, Vec<Node>)], node: Node) {
    if let Some((_, children)) = stack.last_mut() {
        children.push(node);
    }
}

fn heading_level(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

/// Renders markdown. Headings become styled paragraphs so agent text does not add to the page outline.
#[component]
pub fn Markdown(text: String) -> impl IntoView {
    view! { <div class="md">{render(parse(&text))}</div> }
}

fn render(nodes: Vec<Node>) -> Vec<AnyView> {
    nodes.into_iter().map(render_node).collect()
}

fn plain_text(nodes: &[Node]) -> String {
    nodes
        .iter()
        .map(|n| match n {
            Node::Text(t) | Node::Code(t) => t.clone(),
            Node::Break => "\n".into(),
            Node::Rule => String::new(),
            Node::El(_, children) => plain_text(children),
        })
        .collect()
}

fn render_node(node: Node) -> AnyView {
    match node {
        Node::Text(text) => text.into_any(),
        Node::Code(code) => view! { <code>{code}</code> }.into_any(),
        Node::Break => view! { <br /> }.into_any(),
        Node::Rule => view! { <hr /> }.into_any(),
        Node::El(el, children) => match el {
            El::Paragraph => view! { <p>{render(children)}</p> }.into_any(),
            El::Heading(level) => {
                view! { <p class=format!("md-heading md-h{level}")>{render(children)}</p> }.into_any()
            }
            El::Quote => view! { <blockquote>{render(children)}</blockquote> }.into_any(),
            El::CodeBlock => {
                let code = plain_text(&children).trim_end_matches('\n').to_owned();
                view! { <pre><code>{code}</code></pre> }.into_any()
            }
            El::List(None) => view! { <ul>{render(children)}</ul> }.into_any(),
            El::List(Some(start)) => view! { <ol start=start>{render(children)}</ol> }.into_any(),
            El::Item => view! { <li>{render(children)}</li> }.into_any(),
            El::Emphasis => view! { <em>{render(children)}</em> }.into_any(),
            El::Strong => view! { <strong>{render(children)}</strong> }.into_any(),
            El::Strike => view! { <del>{render(children)}</del> }.into_any(),
            El::Link(url) if url.starts_with("https://") || url.starts_with("http://") => view! {
                <a href=url target="_blank" rel="noopener noreferrer">{render(children)}</a>
            }
            .into_any(),
            El::Link(_) => view! { <span class="md-link">{render(children)}</span> }.into_any(),
            El::Image => view! { <span class="md-image">"[image: "{plain_text(&children)}"]"</span> }.into_any(),
            El::Table => {
                let mut parts = children.into_iter();
                let head = parts.next().map(render_node);
                let rows = render(parts.collect());
                view! {
                    <div class="md-table">
                        <table>
                            <thead>{head}</thead>
                            <tbody>{rows}</tbody>
                        </table>
                    </div>
                }
                .into_any()
            }
            El::TableHead | El::TableRow => view! { <tr>{render(children)}</tr> }.into_any(),
            El::TableCell { header: true } => view! { <th>{render(children)}</th> }.into_any(),
            El::TableCell { header: false } => view! { <td>{render(children)}</td> }.into_any(),
            El::Other => render(children).into_any(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_html_stays_text() {
        let nodes = parse("<script>alert(1)</script>");
        assert_eq!(plain_text(&nodes), "<script>alert(1)</script>");
        assert!(!format!("{nodes:?}").contains("Link"));
    }

    #[test]
    fn structure() {
        let nodes = parse("# Title\n\nSome **bold** and `code`.\n\n- [x] done\n\n| a | b |\n|---|---|\n| 1 | 2 |");
        assert_eq!(nodes[0], Node::El(El::Heading(1), vec![Node::Text("Title".into())]));
        assert!(matches!(&nodes[1], Node::El(El::Paragraph, kids) if kids.contains(&Node::Code("code".into()))));
        assert_eq!(plain_text(&nodes[2..3]), "☒ done");
        let Node::El(El::Table, rows) = &nodes[3] else { panic!("expected a table") };
        assert!(matches!(&rows[0], Node::El(El::TableHead, cells) if matches!(cells[0], Node::El(El::TableCell { header: true }, _))));
        assert!(matches!(&rows[1], Node::El(El::TableRow, cells) if matches!(cells[0], Node::El(El::TableCell { header: false }, _))));
    }
}
