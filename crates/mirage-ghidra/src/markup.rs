//! Reader for the decompiler's XML markup. It only accepts what that printer emits.

#[derive(Debug, Default)]
pub struct Node {
    pub name: String,
    attributes: Vec<(String, String)>,
    pub text: String,
    pub children: Vec<Node>,
}

impl Node {
    pub fn number(&self, attribute: &str) -> Option<u64> {
        let (_, value) = self.attributes.iter().find(|(name, _)| name == attribute)?;
        match value.strip_prefix("0x") {
            Some(hex) => u64::from_str_radix(hex, 16).ok(),
            None => value.parse().ok(),
        }
    }

    /// Nodes that carry text, in order.
    pub fn leaves<'a>(&'a self, out: &mut Vec<&'a Node>) {
        if !self.text.is_empty() {
            out.push(self);
        }
        for child in &self.children {
            child.leaves(out);
        }
    }
}

pub fn parse(xml: &str) -> Option<Node> {
    let mut stack = vec![Node::default()];
    let mut rest = xml;
    while let Some(open) = rest.find('<') {
        let text = &rest[..open];
        // Text between elements is formatting; text directly inside one is content.
        let top = stack.last_mut()?;
        if top.children.is_empty() && !top.name.is_empty() {
            top.text.push_str(&unescape(text));
        }
        let close = open + rest[open..].find('>')?;
        let tag = &rest[open + 1..close];
        rest = &rest[close + 1..];
        if let Some(name) = tag.strip_prefix('/') {
            let mut done = stack.pop()?;
            if done.name != name.trim() {
                return None;
            }
            if !done.children.is_empty() {
                done.text.clear();
            }
            stack.last_mut()?.children.push(done);
            continue;
        }
        let (tag, is_empty) = match tag.strip_suffix('/') {
            Some(tag) => (tag, true),
            None => (tag, false),
        };
        let (name, attributes) = tag.split_once(char::is_whitespace).unwrap_or((tag, ""));
        let node = Node {
            name: name.to_string(),
            attributes: parse_attributes(attributes),
            ..Node::default()
        };
        if is_empty {
            stack.last_mut()?.children.push(node);
        } else {
            stack.push(node);
        }
    }
    (stack.len() == 1).then(|| stack.pop())?
}

fn parse_attributes(mut text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    while let Some((name, rest)) = text.split_once("=\"") {
        let Some((value, rest)) = rest.split_once('"') else {
            break;
        };
        out.push((name.trim().to_string(), unescape(value)));
        text = rest;
    }
    out
}

fn unescape(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_nested_elements_and_entities() {
        let root = parse(
            "<function><break indent=\"0x4\"/><op color=\"8\">a &lt;&amp; b</op>\n<syntax> </syntax></function>",
        )
        .unwrap();
        let function = &root.children[0];
        assert_eq!(function.children[0].number("indent"), Some(4));
        assert_eq!(function.children[1].text, "a <& b");
        assert_eq!(function.children[2].text, " ");
        assert!(parse("<a><b></a>").is_none());
    }
}
