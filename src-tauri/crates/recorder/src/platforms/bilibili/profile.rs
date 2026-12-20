use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Archive {
    pub aid: u64,
    pub bvid: String,
    pub title: String,
}

pub(super) fn valid_bvid(bvid: &str) -> bool {
    bvid.starts_with("BV") && bvid.len() > 2 && bvid.bytes().all(|c| c.is_ascii_alphanumeric())
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct NamedId {
    pub id: u64,
    pub title: String,
}

/// Local draft selection, never part of Bilibili's add/edit payload.
/// Incomplete selections can be saved but cannot be submitted.
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UploadTarget {
    Append {
        archive: Option<Archive>,
    },
    Season {
        season: Option<NamedId>,
        section: Option<NamedId>,
    },
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Profile {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<UploadTarget>,
    pub videos: Vec<Video>,
    pub cover: String,
    pub cover43: Option<String>,
    pub title: String,
    // 1 自制，2 转载
    pub copyright: u8,
    pub tid: u64,
    pub tag: String,
    pub desc_format_id: u64,
    pub desc: String,
    pub recreate: i8,
    pub dynamic: String,
    pub interactive: u8,
    pub act_reserve_create: u8,
    pub no_disturbance: u8,
    pub no_reprint: u8,
    pub subtitle: Subtitle,
    pub dolby: u8,
    pub lossless_music: u8,
    pub up_selection_reply: bool,
    pub up_close_reply: bool,
    pub up_close_danmu: bool,
    pub web_os: u8,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Subtitle {
    open: u8,
    lan: String,
}

/// A new self-made submission with Bilibili's usual settings, matching the
/// upload form's defaults (`default_profile` in the frontend).
impl Default for Profile {
    fn default() -> Self {
        Self {
            target: None,
            videos: Vec::new(),
            cover: String::new(),
            cover43: None,
            title: String::new(),
            copyright: 1,
            tid: 27,
            tag: String::new(),
            desc_format_id: 9999,
            desc: String::new(),
            recreate: -1,
            dynamic: String::new(),
            interactive: 0,
            act_reserve_create: 0,
            no_disturbance: 0,
            no_reprint: 0,
            subtitle: Subtitle {
                open: 0,
                lan: String::new(),
            },
            dolby: 0,
            lossless_music: 0,
            up_selection_reply: false,
            up_close_reply: false,
            up_close_danmu: false,
            web_os: 0,
        }
    }
}

impl Profile {
    pub fn is_append(&self) -> bool {
        matches!(self.target, Some(UploadTarget::Append { .. }))
    }

    pub fn validate_target(&self) -> Result<(), &'static str> {
        match &self.target {
            None => Ok(()),
            Some(UploadTarget::Append { archive: Some(a) }) if a.aid > 0 && valid_bvid(&a.bvid) => {
                Ok(())
            }
            Some(UploadTarget::Append { .. }) => Err("请选择要追加分 P 的稿件"),
            Some(UploadTarget::Season {
                season: Some(s),
                section: Some(g),
            }) if s.id > 0 && g.id > 0 => Ok(()),
            Some(UploadTarget::Season { .. }) => Err("请选择合集和分组"),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Video {
    pub title: String,
    pub filename: String,
    pub desc: String,
    pub cid: u64,
}
