//! Account-scoped Bilibili creator-center destinations.
use super::{generate_user_agent_header, upload_json, Account, Client};
use crate::platforms::bilibili::profile::{Archive, NamedId, Profile, UploadTarget, Video};
use reqwest::{Method, Request, RequestBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::HashSet, time::Duration};

#[derive(Serialize)]
pub struct ArchivePage {
    archives: Vec<Archive>,
    more: bool,
}

#[derive(Serialize)]
pub struct Season {
    season: NamedId,
    sections: Vec<NamedId>,
}

pub struct Creator<'a> {
    client: &'a Client,
    account: &'a Account,
    host: &'a str,
}

impl<'a> Creator<'a> {
    pub fn new(client: &'a Client, account: &'a Account) -> Self {
        Self {
            client,
            account,
            host: "https://member.bilibili.com",
        }
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.client
            .request(method, format!("{}{path}", self.host))
            .headers(generate_user_agent_header())
            .header("cookie", &self.account.cookies)
            .header("referer", "https://member.bilibili.com/")
            .timeout(Duration::from_secs(30))
    }

    fn post(&self, path: &str) -> RequestBuilder {
        self.request(Method::POST, path)
            .query(&[("csrf", &self.account.csrf)])
    }

    pub async fn archives(&self, page: u32, keyword: &str) -> Result<ArchivePage, String> {
        let page = page.max(1);
        let data = checked_data(self.request(Method::GET, "/x/web/archives").query(&json!({
            "pn": page,
            "ps": 20,
            "keyword": keyword.trim(),
            "status": "is_pubing,pubed,not_pubed",
            "order": "pubdate",
        })))
        .await?;
        let count = data["page"]["count"].as_u64().ok_or("无法读取稿件总数")?;
        let size = data["page"]["ps"].as_u64().unwrap_or(20);
        let mut archives = Vec::new();
        for item in data["arc_audits"].as_array().into_iter().flatten() {
            let entry = &item["Archive"];
            if entry
                .get("mid")
                .is_some_and(|mid| !owned_by(mid, self.account))
            {
                continue;
            }
            archives.push(serde_json::from_value(entry.clone()).map_err(|_| "无法读取稿件信息")?);
        }
        Ok(ArchivePage {
            archives,
            more: u64::from(page).saturating_mul(size) < count,
        })
    }

    pub async fn seasons(&self) -> Result<Vec<Season>, String> {
        #[derive(Deserialize)]
        struct Entry {
            season: NamedId,
            sections: Option<Sections>,
        }
        #[derive(Deserialize)]
        struct Sections {
            sections: Option<Vec<NamedId>>,
        }
        let mut seasons = Vec::new();
        let mut seen = HashSet::new();
        let mut page = 1;
        loop {
            let mut data = checked_data(
                self.request(Method::GET, "/x2/creative/web/seasons")
                    .query(&[("pn", page), ("ps", 30), ("draft", 1)]),
            )
            .await?;
            let entries = serde_json::from_value::<Option<Vec<Entry>>>(
                data.get_mut("seasons").ok_or("无法读取合集信息")?.take(),
            )
            .map_err(|_| "无法读取合集信息")?
            .unwrap_or_default();
            if entries.is_empty() {
                break;
            }
            let before = seasons.len();
            for entry in entries {
                if !seen.insert(entry.season.id) {
                    continue;
                }
                seasons.push(Season {
                    season: entry.season,
                    sections: entry.sections.and_then(|s| s.sections).unwrap_or_default(),
                });
            }
            if seasons.len() == before
                || data["total"]
                    .as_u64()
                    .is_none_or(|total| seasons.len() as u64 >= total)
            {
                break;
            }
            page += 1;
        }
        Ok(seasons)
    }

    /// Complete the read/modify step after transferring the file, immediately
    /// before recording durable submission intent. Never edit from a draft copy.
    pub async fn prepare_submission(
        &self,
        profile: &Profile,
        video: &Video,
    ) -> Result<Request, String> {
        profile.validate_target()?;
        let request = match &profile.target {
            Some(UploadTarget::Append {
                archive: Some(archive),
            }) => {
                let view = checked_data(
                    self.request(Method::GET, "/x/vupre/web/archive/view")
                        .query(&[("aid", archive.aid)]),
                )
                .await?;
                let payload = append_payload(view, self.account, archive, &profile.title, video)?;
                self.post("/x/vu/web/edit")
                    .query(&[("t", chrono::Utc::now().timestamp_millis())])
                    .json(&payload)
            }
            _ => {
                if let Some(UploadTarget::Season {
                    season: Some(s),
                    section: Some(g),
                }) = &profile.target
                {
                    if !self.seasons().await?.iter().any(|entry| {
                        entry.season.id == s.id
                            && entry.sections.iter().any(|section| section.id == g.id)
                    }) {
                        return Err("该账号的合集或分组已不存在，请重新选择".into());
                    }
                }
                let mut payload = profile.clone();
                payload.target = None;
                payload.videos.push(video.clone());
                self.post("/x/vu/web/add/v3")
                    .query(&[("ts", chrono::Utc::now().timestamp())])
                    .json(&payload)
            }
        };
        request.build().map_err(|_| "无法构建投稿请求".into())
    }

    pub async fn add_to_section(
        &self,
        section: u64,
        aid: u64,
        cid: u64,
        title: &str,
    ) -> Result<(), String> {
        checked_data(
            self.post("/x2/creative/web/season/section/episodes/add")
                .json(&json!({
                    "sectionId": section,
                    "episodes": [{"aid": aid, "cid": cid, "title": title, "charging_pay": 0}],
                    "csrf": self.account.csrf,
                })),
        )
        .await?;
        Ok(())
    }
}

async fn checked_data(request: RequestBuilder) -> Result<Value, String> {
    let mut body = upload_json(request).await.map_err(|e| e.to_string())?;
    match body["code"].as_i64() {
        Some(0) => Ok(body["data"].take()),
        Some(-101) => Err("B 站账号未登录，请重新登录".into()),
        Some(code) => Err(format!("B 站创作中心返回错误码 {code}")),
        None => Err("B 站创作中心响应无效".into()),
    }
}

fn owned_by(mid: &Value, account: &Account) -> bool {
    mid.as_str() == Some(&account.id) || mid.as_u64().is_some_and(|id| id.to_string() == account.id)
}

fn append_payload(
    mut view: Value,
    account: &Account,
    target: &Archive,
    title: &str,
    video: &Video,
) -> Result<Value, String> {
    let mut archive = view.get_mut("archive").ok_or("无法读取原稿件")?.take();
    if archive["aid"] != target.aid
        || archive["bvid"] != target.bvid
        || !owned_by(&archive["mid"], account)
    {
        return Err("原稿件与所选账号或稿件不符，未追加分 P".into());
    }
    if archive["title"]
        .as_str()
        .is_none_or(|s| s.trim().is_empty())
        || archive["cover"]
            .as_str()
            .is_none_or(|s| s.trim().is_empty())
        || !archive["desc"].is_string()
        || !archive["tag"].is_string()
        || archive["tid"].as_u64().is_none_or(|tid| tid == 0)
        || !matches!(archive["copyright"].as_u64(), Some(1..=3))
    {
        return Err("原稿件信息不完整，未追加分 P".into());
    }

    // web/edit replaces all parts. Keep their order and content, not the
    // transcode, audit and other read-only fields returned by archive/view.
    let videos = append_part(view["videos"].take(), title, video)?;
    let mut payload = json!({
        "aid": target.aid,
        "new_web_edit": 1,
        "web_os": 1,
        "handle_staff": false,
        "videos": videos,
        "csrf": account.csrf,
    });
    // Copy only editable metadata. In particular, the web editor sends numeric
    // settings, not the display objects that cause web/edit to return 21001.
    for key in [
        "copyright",
        "source",
        "creation_statement",
        "title",
        "cover",
        "cover43",
        "tid",
        "tag",
        "desc_format_id",
        "desc",
        "desc_v2",
        "dynamic",
        "dynamic_v2",
        "interactive",
        "no_reprint",
        "is_only_self",
        "is_360",
        "mission_id",
        "topic_id",
        "dtime",
        "subtitle",
        "lossless_music",
        "charging_pay",
    ] {
        if !archive[key].is_null() {
            payload[key] = archive[key].take();
        }
    }
    if !archive["human_type2"].is_null() {
        let category = &archive["human_type2"];
        let id = category
            .get("id")
            .unwrap_or(category)
            .as_u64()
            .ok_or("无法识别原稿件的分区，未追加分 P")?;
        payload["human_type2"] = json!(id);
    }
    if !archive["recreate"].is_null() {
        let recreate = &archive["recreate"];
        let switch = recreate
            .get("switch")
            .unwrap_or(recreate)
            .as_i64()
            .filter(|value| (-1..=1).contains(value))
            .ok_or("无法识别原稿件的二创设置，未追加分 P")?;
        payload["recreate"] = json!(switch);
    }
    if let Some(dolby) = archive["dolby"]
        .as_u64()
        .or_else(|| archive["is_dolby"].as_u64())
    {
        payload["dolby"] = json!(dolby);
    }
    for key in ["no_disturbance", "act_reserve_create", "origin_state"] {
        let value = view.get(key).unwrap_or(&archive[key]);
        if let Some(flag) = value.as_u64().or_else(|| value.as_bool().map(u64::from)) {
            payload[key] = json!(flag);
        }
    }
    if let Some(allow) = view["subtitle"]["allow"].as_bool() {
        payload["subtitle"] = json!({
            "open": u8::from(allow),
            "lan": view["subtitle"]["lan"].as_str().unwrap_or_default(),
        });
    }
    if let Some(state) = view["watermark"]["state"].as_u64() {
        payload["watermark"] = json!({"state": state});
    }
    for key in ["desc_v2", "dynamic_v2"] {
        let Some(nodes) = payload.get_mut(key).and_then(Value::as_array_mut) else {
            continue;
        };
        for node in nodes.iter_mut().filter_map(Value::as_object_mut) {
            if let Some(kind) = node.remove("type_id") {
                node.entry("type").or_insert(kind);
            }
        }
    }
    Ok(payload)
}

fn append_part(mut parts: Value, title: &str, video: &Video) -> Result<Vec<Video>, String> {
    for part in parts
        .as_array_mut()
        .filter(|parts| !parts.is_empty())
        .ok_or("无法读取原稿件的分 P")?
    {
        if part.is_object() && part["desc"].is_null() {
            part["desc"] = json!("");
        }
    }
    let mut videos: Vec<Video> =
        serde_json::from_value(parts).map_err(|_| "原稿件分 P 信息不完整，未追加分 P")?;
    if videos
        .iter()
        .any(|part| part.cid == 0 || part.cid == video.cid || part.filename.trim().is_empty())
    {
        return Err("原稿件分 P 信息不完整，未追加分 P".into());
    }
    videos.push(Video {
        title: title.to_owned(),
        ..video.clone()
    });
    Ok(videos)
}

#[cfg(test)]
mod tests {
    use super::super::{submit_video, SubmitError};
    use super::*;
    use wiremock::{
        matchers::{body_json, header, method, path, query_param},
        Mock, MockServer, ResponseTemplate,
    };

    fn account() -> Account {
        Account {
            id: "42".into(),
            cookies: "example=42".into(),
            csrf: "example".into(),
            ..Default::default()
        }
    }

    fn video() -> Video {
        Video {
            title: "generated".into(),
            filename: "new".into(),
            desc: String::new(),
            cid: 3,
        }
    }

    fn view() -> Value {
        json!({
            "archive": {"aid":7, "bvid":"BV123", "mid":42, "title":"remote", "tag":"tag", "desc":"intro",
                "cover":"original.jpg", "cover43":"home.jpg", "tid":27, "copyright":1, "no_reprint":1,
                "human_type2":{"id":101,"name":"display name"}, "recreate":{"switch":-1},
                "is_only_self":1, "is_dolby":1, "state":0, "tp_info":{}, "limited_free":{},
                "desc_v2":[{"type_id":1,"raw_text":"intro"}]},
            "watermark":{"state":1}, "subtitle":{"allow":true,"lan":"zh-CN","draft_list":[]},
            "no_disturbance":1, "act_reserve_create":false,
            "videos":[{"cid":2,"title":"first","filename":"a","desc":"original","status":0,"duration":30},
                {"cid":1,"title":"second","filename":"b","aid":7,"index":2}]
        })
    }

    fn archive() -> Archive {
        Archive {
            aid: 7,
            bvid: "BV123".into(),
            title: "cached".into(),
        }
    }

    #[tokio::test]
    async fn search_and_append_use_the_selected_account_and_latest_complete_remote_parts() {
        let server = MockServer::start().await;
        let client = Client::new();
        let account = account();
        let creator = Creator {
            host: &server.uri(),
            ..Creator::new(&client, &account)
        };
        Mock::given(path("/x/web/archives")).and(header("cookie", "example=42"))
            .and(query_param("keyword", "demo")).and(query_param("pn","2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"code":0,"data":{
                "page":{"count":41,"ps":20}, "arc_audits":[{"Archive":view()["archive"]},{"Archive":{"mid":43}}]
            }}))).expect(1).mount(&server).await;
        let page = creator.archives(2, "demo").await.unwrap();
        assert!(page.more);
        assert_eq!(page.archives.len(), 1);
        assert_eq!(page.archives[0].aid, 7);

        Mock::given(path("/x/vupre/web/archive/view"))
            .and(header("cookie", "example=42"))
            .and(query_param("aid", "7"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"code":0,"data":view()})))
            .expect(1)
            .mount(&server)
            .await;
        let profile = Profile {
            target: Some(UploadTarget::Append {
                archive: Some(archive()),
            }),
            title: "new part".into(),
            videos: vec![video()],
            ..Default::default()
        };
        let request = creator
            .prepare_submission(&profile, &video())
            .await
            .unwrap();
        assert_eq!(request.url().path(), "/x/vu/web/edit");
        let payload: Value =
            serde_json::from_slice(request.body().unwrap().as_bytes().unwrap()).unwrap();
        assert_eq!(payload["title"], "remote");
        assert_eq!(payload["cover"], "original.jpg");
        assert_eq!(payload["cover43"], "home.jpg");
        assert_eq!(payload["aid"], 7);
        assert_eq!(payload["new_web_edit"], 1);
        assert_eq!(payload["human_type2"], 101);
        assert_eq!(payload["recreate"], -1);
        assert_eq!(payload["is_only_self"], 1);
        assert_eq!(payload["dolby"], 1);
        assert_eq!(payload["no_reprint"], 1);
        assert_eq!(payload["watermark"]["state"], 1);
        assert_eq!(payload["subtitle"], json!({"open":1,"lan":"zh-CN"}));
        assert_eq!(payload["no_disturbance"], 1);
        assert_eq!(payload["act_reserve_create"], 0);
        assert_eq!(payload["desc_v2"][0]["type"], 1);
        assert_eq!(
            payload["videos"],
            json!([
                {"cid":2,"title":"first","filename":"a","desc":"original"},
                {"cid":1,"title":"second","filename":"b","desc":""},
                {"cid":3,"title":"new part","filename":"new","desc":""}
            ])
        );
        for key in [
            "target",
            "mid",
            "state",
            "tp_info",
            "limited_free",
            "is_dolby",
        ] {
            assert!(payload.get(key).is_none(), "{key}");
        }
        Mock::given(method("POST"))
            .and(path("/x/vu/web/edit"))
            .and(query_param("csrf", "example"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"code":0,"data":null})))
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(
            submit_video(&client, request, Some(&archive()))
                .await
                .unwrap()
                .bvid,
            "BV123"
        );
    }

    #[test]
    fn append_handles_legacy_scalar_settings_and_missing_optional_fields() {
        let mut data = view();
        data["archive"]["human_type2"] = json!(0);
        data["archive"]["recreate"] = json!(1);
        let payload =
            append_payload(data.clone(), &account(), &archive(), "third", &video()).unwrap();
        assert_eq!(payload["human_type2"], 0);
        assert_eq!(payload["recreate"], 1);

        data["archive"]["human_type2"] = Value::Null;
        data["archive"].as_object_mut().unwrap().remove("recreate");
        let payload = append_payload(data, &account(), &archive(), "third", &video()).unwrap();
        assert!(payload.get("human_type2").is_none());
        assert!(payload.get("recreate").is_none());
    }

    #[test]
    fn incomplete_or_wrong_remote_archive_cannot_replace_parts() {
        for (pointer, replacement) in [
            ("/archive/mid", json!(100)),
            ("/archive/bvid", json!("BV999")),
            ("/archive/aid", json!(13)),
            ("/archive/title", Value::Null),
            ("/archive/recreate", json!({"unexpected":1})),
            ("/archive/human_type2", json!({"id":-1})),
            ("/videos", json!([])),
            ("/videos/0/filename", json!("")),
            ("/videos/1/cid", Value::Null),
        ] {
            let mut data = view();
            *data.pointer_mut(pointer).unwrap() = replacement;
            assert!(
                append_payload(data, &account(), &archive(), "title", &video()).is_err(),
                "{pointer}"
            );
        }
    }

    #[tokio::test]
    async fn only_a_valid_section_can_receive_a_new_submission() {
        let server = MockServer::start().await;
        let client = Client::new();
        let account = account();
        let creator = Creator {
            host: &server.uri(),
            ..Creator::new(&client, &account)
        };
        let season = NamedId {
            id: 5,
            title: "series".into(),
        };
        let section = NamedId {
            id: 6,
            title: "part".into(),
        };
        Mock::given(path("/x2/creative/web/seasons"))
            .and(header("cookie", "example=42"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"code":0,"data":{
                    "seasons":[{"season":season,"sections":{"sections":[section]}}],"total":1
                }})),
            )
            .expect(2)
            .mount(&server)
            .await;
        let mut profile = Profile {
            title: "episode".into(),
            ..Default::default()
        };
        let plain = creator
            .prepare_submission(&profile, &video())
            .await
            .unwrap();
        profile.target = Some(UploadTarget::Season {
            season: Some(season.clone()),
            section: Some(section.clone()),
        });
        let request = creator
            .prepare_submission(&profile, &video())
            .await
            .unwrap();
        assert_eq!(request.url().path(), "/x/vu/web/add/v3");
        assert_eq!(
            request.body().unwrap().as_bytes(),
            plain.body().unwrap().as_bytes()
        );
        Mock::given(path("/x2/creative/web/season/section/episodes/add")).and(method("POST"))
            .and(query_param("csrf","example"))
            .and(body_json(json!({"sectionId":6,"episodes":[{"aid":17,"cid":3,"title":"episode","charging_pay":0}],"csrf":"example"})))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"code":-400})))
            .expect(1).mount(&server).await;
        assert!(creator
            .add_to_section(section.id, 17, video().cid, &profile.title)
            .await
            .is_err());
        profile.target = Some(UploadTarget::Season {
            season: Some(season),
            section: Some(NamedId { id: 77, ..section }),
        });
        assert!(creator
            .prepare_submission(&profile, &video())
            .await
            .is_err());
        profile.target = Some(UploadTarget::Append { archive: None });
        assert!(creator
            .prepare_submission(&profile, &video())
            .await
            .is_err());
    }

    #[tokio::test]
    async fn mismatched_edit_confirmation_is_not_retryable() {
        let server = MockServer::start().await;
        let client = Client::new();
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"code":0,"data":{"aid":8,"bvid":"BV999"}})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let request = client.post(server.uri()).build().unwrap();
        assert_eq!(
            submit_video(&client, request, Some(&archive()))
                .await
                .unwrap_err(),
            SubmitError::Indeterminate
        );
    }
}
