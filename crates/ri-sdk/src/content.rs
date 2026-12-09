use serde::{
    de::{self, Deserializer, SeqAccess, Visitor},
    ser::SerializeSeq,
    Deserialize, Serialize, Serializer,
};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text { text: String },
    ImageUrl { image_url: ImageUrlBlock },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ImageUrlBlock {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Content(pub Vec<ContentBlock>);

impl ContentBlock {
    pub fn text(s: impl Into<String>) -> Self {
        Self::Text { text: s.into() }
    }

    pub fn image_url(url: impl Into<String>, detail: Option<String>) -> Self {
        Self::ImageUrl {
            image_url: ImageUrlBlock {
                url: url.into(),
                detail,
                name: None,
            },
        }
    }

    pub fn image_url_named(
        url: impl Into<String>,
        detail: Option<String>,
        name: impl Into<String>,
    ) -> Self {
        Self::ImageUrl {
            image_url: ImageUrlBlock {
                url: url.into(),
                detail,
                name: Some(name.into()),
            },
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContentField(pub Vec<ContentBlock>);

impl Serialize for ContentField {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        if self.0.len() == 1 {
            if let ContentBlock::Text { text } = &self.0[0] {
                return serializer.serialize_str(text);
            }
        }
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for block in &self.0 {
            seq.serialize_element(block)?;
        }
        seq.end()
    }
}

struct ContentFieldVisitor;

impl<'de> Visitor<'de> for ContentFieldVisitor {
    type Value = ContentField;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a string or an array of content blocks")
    }

    fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(ContentField(vec![ContentBlock::Text {
            text: v.to_string(),
        }]))
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let mut blocks = Vec::new();
        while let Some(block) = seq.next_element()? {
            blocks.push(block);
        }
        Ok(ContentField(blocks))
    }
}

impl<'de> Deserialize<'de> for ContentField {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(ContentFieldVisitor)
    }
}

impl ContentField {
    pub fn text(s: impl Into<String>) -> Self {
        Self(vec![ContentBlock::text(s)])
    }

    pub fn from_blocks(blocks: Vec<ContentBlock>) -> Self {
        Self(blocks)
    }

    pub fn as_plain_text(&self) -> Option<&str> {
        if let [ContentBlock::Text { text }] = self.0.as_slice() {
            Some(text.as_str())
        } else {
            None
        }
    }

    pub fn blocks(&self) -> &[ContentBlock] {
        &self.0
    }
}

impl From<String> for ContentField {
    fn from(s: String) -> Self {
        Self(vec![ContentBlock::Text { text: s }])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_text_only_content_field_serializes_to_json_string() {
        let cf = ContentField::text("hello");
        let json = serde_json::to_string(&cf).unwrap();
        assert_eq!(json, "\"hello\"");
    }

    #[test]
    fn test_content_field_deserializes_from_string() {
        let cf: ContentField = serde_json::from_str("\"hello\"").unwrap();
        assert_eq!(cf.as_plain_text(), Some("hello"));
    }

    #[test]
    fn test_multimodal_content_field_serializes_to_array() {
        let cf = ContentField(vec![
            ContentBlock::text("caption"),
            ContentBlock::image_url("https://example.com/img.png", Some("high".to_string())),
        ]);
        let json = serde_json::to_string(&cf).unwrap();
        assert!(json.starts_with('['));
        assert!(json.contains(r#""type":"image_url""#));
    }

    #[test]
    fn test_content_field_deserializes_from_array() {
        let json = r#"[{"type":"text","text":"caption"},{"type":"image_url","image_url":{"url":"https://example.com/img.png","detail":"high"}}]"#;
        let cf: ContentField = serde_json::from_str(json).unwrap();
        assert_eq!(cf.blocks().len(), 2);
        assert_eq!(cf.as_plain_text(), None);
    }

    #[test]
    fn test_two_text_blocks_serializes_as_array_not_collapsed() {
        let cf = ContentField(vec![
            ContentBlock::text("first"),
            ContentBlock::text("second"),
        ]);
        let json = serde_json::to_string(&cf).unwrap();
        assert!(json.starts_with('['));
        assert!(!json.starts_with('"'));
    }

    #[test]
    fn test_content_transparent_serializes_as_array() {
        let c = Content(vec![ContentBlock::text("a"), ContentBlock::text("b")]);
        let json = serde_json::to_string(&c).unwrap();
        assert_eq!(
            json,
            r#"[{"type":"text","text":"a"},{"type":"text","text":"b"}]"#
        );
    }

    #[test]
    fn test_image_url_block_serialization() {
        let block = ImageUrlBlock {
            url: "https://example.com/img.png".into(),
            detail: Some("high".into()),
            name: Some("img.png".into()),
        };
        let json = serde_json::to_string(&block).unwrap();
        assert!(json.contains(r#""url":"https://example.com/img.png""#));
        assert!(json.contains(r#""detail":"high""#));
    }

    #[test]
    fn test_image_url_block_skips_none_detail() {
        let block = ImageUrlBlock {
            url: "https://example.com/img.png".into(),
            detail: None,
            name: None,
        };
        let json = serde_json::to_string(&block).unwrap();
        let parsed: ImageUrlBlock = serde_json::from_str(&json).unwrap();
        assert!(parsed.detail.is_none());
    }
}
