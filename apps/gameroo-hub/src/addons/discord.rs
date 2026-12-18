//! Bind a seller to a Discord user by checking a one-use code in the bot's DMs.
use super::{Accounts, Duration, Fail, User, Value, json, now};
use crate::accounts::{base64url, random};
use rusqlite::params;

fn unavailable() -> Fail {
    Fail::new(503, None, "Discord is unavailable. Try again shortly.")
}

fn valid_id(id: &str) -> bool {
    (17..=20).contains(&id.len())
        && id.as_bytes()[0].is_ascii_digit()
        && !id.starts_with('0')
        && id.parse::<u64>().is_ok()
}

fn matches(messages: &Value, id: &str, code: &str) -> bool {
    !code.is_empty()
        && messages.as_array().is_some_and(|rows| {
            rows.iter().any(|m| {
                m["author"]["id"] == id
                    && m["author"]["bot"] != true
                    && m["webhook_id"].is_null()
                    && m["content"].as_str().is_some_and(|v| v.trim() == code)
            })
        })
}

fn check(token: &str, id: &str, code: &str) -> Result<bool, Fail> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(8)))
        .max_redirects(0)
        .build()
        .into();
    let auth = format!("Bot {}", token.trim());
    let channel = agent
        .post("https://discord.com/api/v10/users/@me/channels")
        .header("Authorization", &auth)
        .header("Content-Type", "application/json")
        .send(json!({"recipient_id":id}).to_string().as_bytes())
        .map_err(|_| unavailable())?
        .body_mut()
        .with_config()
        .limit(65536)
        .read_to_vec()
        .map_err(|_| unavailable())?;
    let channel: Value = serde_json::from_slice(&channel).map_err(|_| unavailable())?;
    let cid = channel["id"]
        .as_str()
        .filter(|x| valid_id(x) && channel["type"] == 1)
        .ok_or_else(unavailable)?;
    let bytes = agent
        .get(format!(
            "https://discord.com/api/v10/channels/{cid}/messages?limit=10"
        ))
        .header("Authorization", &auth)
        .call()
        .map_err(|_| unavailable())?
        .body_mut()
        .with_config()
        .limit(524288)
        .read_to_vec()
        .map_err(|_| unavailable())?;
    Ok(matches(
        &serde_json::from_slice(&bytes).map_err(|_| unavailable())?,
        id,
        code,
    ))
}

pub(super) fn verify(a: &Accounts, me: &User, action: &str, v: &Value) -> Result<Value, Fail> {
    let dir = std::env::var_os("CREDENTIALS_DIRECTORY").ok_or_else(unavailable)?;
    let token = std::fs::read_to_string(std::path::PathBuf::from(dir).join("discord-seller"))
        .map_err(|_| unavailable())?;
    let at = now() as i64;
    if action == "discord.start" {
        let id = v["discord_id"].as_str().unwrap_or("").trim();
        if !valid_id(id) {
            return Err(Fail::new(
                400,
                Some("discord_id"),
                "Enter your numeric Discord user ID.",
            ));
        }
        let code = format!(
            "GR-{}-{}",
            me.id,
            base64url(&random::<16>().map_err(|_| unavailable())?)
        );
        let changed=a.db(|db|db.mk_run("INSERT INTO mk_discord(user_id,discord_id,code,expires) VALUES (?1,?2,?3,?4)
            ON CONFLICT(user_id) DO UPDATE SET discord_id=excluded.discord_id,code=excluded.code,expires=excluded.expires WHERE verified=0 AND expires<=?5",params![me.id,id,code,at+900,at+870]))?;
        if changed == 0 {
            return Err(Fail::new(
                409,
                None,
                "Already linked or a code was just issued. Wait 30 seconds before trying again.",
            ));
        }
        return Ok(json!({"ok":true}));
    }
    let row=a.db(|db|db.mk_one("UPDATE mk_discord SET checked=?2 WHERE user_id=?1 AND verified=0 AND expires>?2 AND checked<=?2-10 RETURNING discord_id,code",params![me.id,at]))?
        .ok_or_else(||Fail::new(409,None,"Wait 10 seconds between checks. Request a new code if yours expired."))?;
    let (id, code) = (
        row["discord_id"].as_str().unwrap_or(""),
        row["code"].as_str().unwrap_or(""),
    );
    if !valid_id(id) || !check(&token, id, code)? {
        return Err(Fail::new(
            400,
            None,
            "No matching message yet. Send the exact code from the Discord account shown, then check again.",
        ));
    }
    let changed=a.db(|db|db.mk_run("UPDATE OR IGNORE mk_discord SET verified=?4, code='', expires=0 WHERE user_id=?1 AND discord_id=?2 AND code=?3 AND verified=0 AND expires>?4",params![me.id,id,code,now() as i64]))?;
    if changed != 1 {
        return Err(Fail::new(
            409,
            None,
            "The code expired, changed or this Discord account is already linked.",
        ));
    }
    Ok(json!({"ok":true}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_exact_message_from_the_expected_user_counts() {
        let id = "123456789012345678";
        assert!(valid_id(id));
        assert!(!valid_id("12345678901234567/"));
        let mut data = json!([{"author":{"id":id},"content":" GR-42-example "}]);
        assert!(matches(&data, id, "GR-42-example"));
        assert!(!matches(&data, id, "GR-42"));
        assert!(!matches(&data, "123456789012345679", "GR-42-example"));
        data[0]["author"]["bot"] = json!(true);
        assert!(!matches(&data, id, "GR-42-example"));
    }
}
