use std::str::FromStr;

use crate::database::account::AccountRow;
use crate::state::State;
use crate::state_type;
use chrono::Utc;
use recorder::account::Account;
use recorder::platforms::bilibili::api::UserInfoCache;
use recorder::platforms::bilibili::api::{QrInfo, QrStatus};
use recorder::platforms::{bilibili, douyin, huya, kuaishou, tiktok, PlatformType};
use recorder::UserInfo;

use axum::http::HeaderValue;
#[cfg(feature = "gui")]
use tauri::State as TauriState;

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn get_accounts(state: state_type!()) -> Result<super::AccountInfo, String> {
    let account_info = super::AccountInfo {
        accounts: state.db.get_accounts().await?,
    };
    Ok(account_info)
}

fn get_item_from_cookies(name: &str, cookies: &str) -> Result<String, String> {
    Ok(cookies
        .split(';')
        .map(str::trim)
        .find_map(|cookie| cookie.strip_prefix(format!("{name}=").as_str()))
        .ok_or_else(|| format!("Invalid cookies: missing {name}").to_string())?
        .to_string())
}

/// Builds the account used for platform user-info lookups. Only Bilibili and
/// Huya need a cookie-derived id; missing cookies keep their platform errors.
fn lookup_account(platform: PlatformType, cookies: &str) -> Result<Account, String> {
    let mut account = Account {
        platform: platform.as_str().to_string(),
        cookies: cookies.to_string(),
        ..Default::default()
    };
    match platform {
        PlatformType::BiliBili => {
            account.csrf = get_item_from_cookies("bili_jct", cookies)
                .map_err(|_| "Invalid bilibili cookies".to_string())?;
            account.id = get_item_from_cookies("DedeUserID", cookies)?;
        }
        PlatformType::Huya => account.id = get_item_from_cookies("yyuid", cookies)?,
        _ => {}
    }
    Ok(account)
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn add_account(
    state: state_type!(),
    platform: String,
    cookies: &str,
) -> Result<(), String> {
    // check if cookies is valid
    if let Err(e) = cookies.parse::<HeaderValue>() {
        return Err(format!("Invalid cookies: {e}"));
    }

    let platform = PlatformType::from_str(&platform).map_err(|_| "Invalid platform".to_string())?;

    let account = lookup_account(platform, cookies)?;

    // fetch basic account user info
    let client = reqwest::Client::new();
    let user_info = match platform {
        PlatformType::BiliBili => bilibili::api::get_user_info(&client, &account, &account.id)
            .await
            .map(|info| UserInfo {
                user_id: info.user_id,
                user_name: info.user_name,
                user_avatar: info.user_avatar_url,
            })
            .map_err(|e| e.to_string())?,
        PlatformType::Douyin => douyin::api::get_user_info(&client, &account)
            .await
            .map(|info| UserInfo {
                // For Douyin, use sec_uid as the primary identifier in id_str field
                user_id: info.sec_uid,
                user_name: info.nickname,
                user_avatar: info
                    .avatar_thumb
                    .url_list
                    .first()
                    .cloned()
                    .unwrap_or_default(),
            })
            .map_err(|e| format!("Failed to get Douyin user info: {e}"))?,
        PlatformType::Douyu => {
            return Err("斗鱼录制和弹幕不需要登录账号".to_string());
        }
        PlatformType::Huya => huya::api::get_user_info(&client, &account)
            .await
            .map_err(|e| format!("Failed to get Huya user info: {e}"))?,
        PlatformType::Youtube => UserInfo {
            // YouTube recording only needs the supplied browser cookies; it
            // does not require a Google API user lookup to save the account.
            user_id: format!("youtube:{}", uuid::Uuid::new_v4()),
            user_name: "YouTube Cookie".to_string(),
            user_avatar: String::new(),
        },
        PlatformType::Kuaishou => kuaishou::api::get_user_info(&client, &account)
            .await
            .map_err(|e| format!("Failed to get Kuaishou user info: {e}"))?,
        PlatformType::Xiaohongshu => {
            return Err("Unsupported platform".to_string());
        }
        PlatformType::Twitch => {
            return Err("Twitch 不需要账号 Cookie".to_string());
        }
        PlatformType::TikTok => tiktok::api::get_user_info(&client, &account)
            .await
            .map_err(|e| format!("Failed to get TikTok user info: {e}"))?,
        PlatformType::Weibo | PlatformType::Rtmp => {
            return Err("Unsupported platform".to_string());
        }
    };

    if platform == PlatformType::BiliBili {
        if let Err(error) = state.db.save_user_info(&user_info).await {
            log::warn!("Failed to persist Bilibili user info: {error}");
        }
    }

    let row = AccountRow {
        platform: account.platform,
        uid: user_info.user_id,
        name: user_info.user_name,
        avatar: user_info.user_avatar,
        csrf: account.csrf,
        cookies: account.cookies,
        created_at: Utc::now().to_rfc3339(),
    };
    state.db.add_account(&row).await?;
    Ok(())
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn remove_account(
    state: state_type!(),
    platform: String,
    uid: String,
) -> Result<(), String> {
    if platform == "bilibili" {
        let account = state.db.get_account(&platform, &uid).await?;
        let client = reqwest::Client::new();
        let _ = bilibili::api::logout(&client, &account.to_account()).await;
    }
    Ok(state.db.remove_account(&platform, &uid).await?)
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn get_account_count(state: state_type!()) -> Result<u64, String> {
    Ok(state.db.get_accounts().await?.len() as u64)
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn get_qr_status(_state: state_type!(), qrcode_key: &str) -> Result<QrStatus, ()> {
    let client = reqwest::Client::new();
    match bilibili::api::get_qr_status(&client, qrcode_key).await {
        Ok(qr_status) => Ok(qr_status),
        Err(_e) => Err(()),
    }
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn get_qr(_state: state_type!()) -> Result<QrInfo, ()> {
    let client = reqwest::Client::new();
    match bilibili::api::get_qr(&client).await {
        Ok(qr_info) => Ok(qr_info),
        Err(_e) => Err(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_account_for_bilibili_fills_id_and_csrf() {
        let account =
            lookup_account(PlatformType::BiliBili, "DedeUserID=42; bili_jct=csrf-token").unwrap();
        assert_eq!(account.platform, "bilibili");
        assert_eq!(account.id, "42");
        assert_eq!(account.csrf, "csrf-token");
        assert_eq!(account.cookies, "DedeUserID=42; bili_jct=csrf-token");
        assert!(account.name.is_empty());
        assert!(account.avatar.is_empty());
    }

    #[test]
    fn lookup_account_accepts_empty_bilibili_csrf_value() {
        let account = lookup_account(PlatformType::BiliBili, "bili_jct=; DedeUserID=42").unwrap();
        assert_eq!(account.csrf, "");
        assert_eq!(account.id, "42");
    }

    #[test]
    fn lookup_account_reports_missing_bilibili_csrf_before_uid() {
        let error = lookup_account(PlatformType::BiliBili, "SESSDATA=x").unwrap_err();
        assert_eq!(error, "Invalid bilibili cookies");
        // Even with no DedeUserID, the csrf check runs first and keeps its wording.
        let error = lookup_account(PlatformType::BiliBili, "DedeUserID=42").unwrap_err();
        assert_eq!(error, "Invalid bilibili cookies");
    }

    #[test]
    fn lookup_account_reports_missing_bilibili_uid_after_csrf() {
        let error = lookup_account(PlatformType::BiliBili, "bili_jct=csrf-token").unwrap_err();
        assert_eq!(error, "Invalid cookies: missing DedeUserID");
    }

    #[test]
    fn lookup_account_for_huya_only_fills_id() {
        let account = lookup_account(PlatformType::Huya, "yyuid=7; other=x").unwrap();
        assert_eq!(account.platform, "huya");
        assert_eq!(account.id, "7");
        assert!(account.csrf.is_empty());
        assert!(account.name.is_empty());
        let error = lookup_account(PlatformType::Huya, "other=x").unwrap_err();
        assert_eq!(error, "Invalid cookies: missing yyuid");
    }

    #[test]
    fn lookup_account_leaves_other_platforms_without_cookie_fields() {
        for platform in [
            PlatformType::Douyin,
            PlatformType::Kuaishou,
            PlatformType::TikTok,
        ] {
            let account = lookup_account(platform, "session=abc").unwrap();
            assert_eq!(account.platform, platform.as_str());
            assert!(account.id.is_empty());
            assert!(account.csrf.is_empty());
            assert_eq!(account.cookies, "session=abc");
            assert!(account.name.is_empty());
            assert!(account.avatar.is_empty());
        }
    }

    #[tokio::test]
    async fn test_get_item_from_cookies() {
        let cookies = "DedeUserID=1234567890; bili_jct=1234567890; yyuid=1234567890";
        let uid = get_item_from_cookies("DedeUserID", cookies).unwrap();
        assert_eq!(uid, "1234567890");
        let uid = get_item_from_cookies("yyuid", cookies).unwrap();
        assert_eq!(uid, "1234567890");
        let uid = get_item_from_cookies("bili_jct", cookies).unwrap();
        assert_eq!(uid, "1234567890");
        let uid = get_item_from_cookies("unknown", cookies).unwrap_err();
        assert_eq!(uid, "Invalid cookies: missing unknown");
    }

    #[test]
    fn test_get_item_from_cookies_empty() {
        let result = get_item_from_cookies("key", "");
        assert!(result.is_err());
    }

    #[test]
    fn test_get_item_from_cookies_no_value() {
        let cookies = "key1=; key2=value2";
        let result = get_item_from_cookies("key1", cookies).unwrap();
        assert_eq!(result, "");
    }

    #[test]
    fn test_get_item_from_cookies_special_chars() {
        let cookies = "token=abc%3Ddef; session=xyz123";
        let result = get_item_from_cookies("token", cookies).unwrap();
        assert_eq!(result, "abc%3Ddef");
    }

    #[test]
    fn test_get_item_from_cookies_whitespace_handling() {
        let cookies = "  key1=val1  ;  key2=val2  ";
        let result = get_item_from_cookies("key1", cookies).unwrap();
        assert_eq!(result, "val1");
        let result = get_item_from_cookies("key2", cookies).unwrap();
        assert_eq!(result, "val2");
    }
}
