//! GameRoo accounts: the rules for a display name, an email and a password,
//! the same on the hub (which enforces them) and in the launcher (which
//! shows them as the player types), and the message a player's SixM key
//! signs to be linked to an account. See GAMEROO-HUB.md.

/// A display name's length, in characters.
pub const NAME_MIN: usize = 3;
pub const NAME_MAX: usize = 20;
/// A password's length, in characters.
pub const PASSWORD_MIN: usize = 10;
pub const PASSWORD_MAX: usize = 128;
/// The longest email.
pub const EMAIL_MAX: usize = 254;
/// What a key-link signature starts with, so it can't be taken for any
/// other signature the key makes.
pub const LINK_DOMAIN: &str = "gameroo-link-key";

/// Names nobody gets, whatever the case or the `_`, `-`, `.` and spaces.
const RESERVED: &[&str] = &[
    "admin", "administrator", "gameroo", "moderator", "mod", "mods", "staff", "support", "system", "server",
    "servers", "root", "owner", "official", "help", "helpdesk", "security", "null", "undefined", "anonymous",
    "everyone", "here", "nobody", "developer", "developers", "team", "hub", "launcher", "sixm", "larp", "console",
];
/// Nor any name starting with these.
const RESERVED_START: &[&str] = &["admin", "gameroo", "moderator", "official", "staff", "support"];

/// The most common passwords long enough to pass the length rule.
const COMMON: &[&str] = &[
    "1234567890", "0123456789", "1234567891", "12345678910", "0987654321", "123456789a", "a123456789",
    "1q2w3e4r5t", "1qaz2wsx3edc", "zaq12wsxcde3", "qwertyuiop", "qwerty1234", "qwerty12345", "qwerty123456",
    "asdfghjkl1", "password12", "password123", "password1234", "password!!", "passw0rd123", "p@ssw0rd123",
    "iloveyou12", "iloveyou123", "letmein123", "welcome123", "admin12345", "administrator", "football123",
    "baseball123", "princess123", "sunshine123", "superman123", "monkey12345", "dragon12345", "abc1234567",
    "abcdefghij", "abcd123456", "qazwsxedcrfv", "1234qwerty", "1234554321", "1122334455", "1234512345",
    "gameroo123", "gameroo1234", "changeme123",
];

/// A display name as it is kept: trimmed, or why it can't be one.
/// 3 to 20 of `A-Z a-z 0-9 _ - .` and single spaces.
pub fn check_display_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    let n = name.chars().count();
    if !(NAME_MIN..=NAME_MAX).contains(&n) {
        return Err(format!("A display name is {NAME_MIN} to {NAME_MAX} characters."));
    }
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '_' | '-' | '.')) {
        return Err("Use letters, digits, spaces, _ - and . only.".into());
    }
    if name.contains("  ") {
        return Err("No double spaces.".into());
    }
    if !name.chars().any(|c| c.is_ascii_alphanumeric()) {
        return Err("Use at least one letter or digit.".into());
    }
    let bare: String = display_key(name).chars().filter(char::is_ascii_alphanumeric).collect();
    if RESERVED.contains(&bare.as_str()) || RESERVED_START.iter().any(|r| bare.starts_with(r)) {
        return Err("That name is reserved.".into());
    }
    Ok(name.to_owned())
}

/// What makes two display names the same: case doesn't count.
pub fn display_key(name: &str) -> String {
    name.trim().to_ascii_lowercase()
}

/// An email as it is kept: trimmed and lower case, or why it can't be one.
/// Only its shape is checked; nothing is sent to it.
pub fn check_email(email: &str) -> Result<String, String> {
    let email = email.trim().to_lowercase();
    let bad = || Err("That doesn't look like an email address.".to_owned());
    if email.len() > EMAIL_MAX {
        return Err(format!("An email is at most {EMAIL_MAX} characters."));
    }
    let Some((local, domain)) = email.split_once('@') else { return bad() };
    if local.is_empty() || local.len() > 64 || domain.contains('@') {
        return bad();
    }
    if email.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '<' | '>' | '"' | ',' | ';' | '\\')) {
        return bad();
    }
    let labels: Vec<&str> = domain.split('.').collect();
    if labels.len() < 2 || labels.iter().any(|l| l.is_empty() || l.starts_with('-') || l.ends_with('-')) {
        return bad();
    }
    Ok(email)
}

/// Whether `password` may be used by the account with this email and
/// display name (either may be empty, when not known yet).
pub fn check_password(password: &str, email: &str, name: &str) -> Result<(), String> {
    let n = password.chars().count();
    if n < PASSWORD_MIN {
        return Err(format!("A password is at least {PASSWORD_MIN} characters."));
    }
    if n > PASSWORD_MAX {
        return Err(format!("A password is at most {PASSWORD_MAX} characters."));
    }
    let lower = password.to_lowercase();
    let same = |s: &str| !s.trim().is_empty() && lower == s.trim().to_lowercase();
    let local = email.split('@').next().unwrap_or_default();
    if same(email) || same(local) || same(name) {
        return Err("Don't use your email or display name as your password.".into());
    }
    if COMMON.contains(&lower.as_str()) || lower.chars().all(|c| lower.starts_with(c)) {
        return Err("That password is too common: pick another.".into());
    }
    Ok(())
}

/// The bytes a player's SixM key signs to be linked to account `user` with
/// `challenge` (from `GET /v1/me/key-challenge`).
pub fn link_message(user: i64, challenge: &str) -> Vec<u8> {
    format!("{LINK_DOMAIN}\n{user}\n{challenge}").into_bytes()
}

/// What a queue join is signed for (`POST /v1/queue/<server>`).
pub const QUEUE_DOMAIN: &str = "gameroo-queue";

/// The bytes a player's SixM key signs to take a place in `server`'s queue
/// at `time` (unix seconds). Both keys are hex, in lower case.
pub fn queue_message(server: &str, key: &str, time: u64) -> Vec<u8> {
    format!("{QUEUE_DOMAIN}\n{server}\n{key}\n{time}").into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_names() {
        assert_eq!(check_display_name("  Roo Racer ").unwrap(), "Roo Racer");
        for good in ["abc", "a.b-c_d", "Player 1", "x".repeat(20).as_str(), "Badminton"] {
            assert!(check_display_name(good).is_ok(), "{good}");
        }
        for bad in ["ab", "", "x".repeat(21).as_str(), "two  spaces", "emoji 🙂", "tab\there", "Ädmin", "...", "Admin", "ADMIN", "ad.min", "GameRoo Team", "admin1", "System", "server"] {
            assert!(check_display_name(bad).is_err(), "{bad}");
        }
        assert_eq!(display_key("Roo Racer"), display_key("roo racer"));
    }

    #[test]
    fn emails() {
        assert_eq!(check_email(" Someone@Example.COM ").unwrap(), "someone@example.com");
        assert!(check_email("a.b+c@mail.example.com").is_ok());
        for bad in ["", "nobody", "@example.com", "a@b", "a@@example.com", "a b@example.com", "a@example..com", "a@-x.com", "a@example.com,b@example.com"] {
            assert!(check_email(bad).is_err(), "{bad}");
        }
        assert!(check_email(&format!("{}@example.com", "a".repeat(250))).is_err());
    }

    #[test]
    fn passwords() {
        assert!(check_password("correct horse battery", "a@example.com", "Roo").is_ok());
        assert!(check_password("short", "", "").is_err());
        assert!(check_password(&"x1".repeat(65), "", "").is_err());
        assert!(check_password("Password123", "", "").is_err(), "common, any case");
        assert!(check_password("aaaaaaaaaaaa", "", "").is_err());
        assert!(check_password("someone@example.com", "someone@example.com", "").is_err());
        assert!(check_password("SomeoneLong", "someonelong@example.com", "").is_err());
        assert!(check_password("Roo Racer 99", "", "roo racer 99").is_err());
    }

    #[test]
    fn the_link_message_names_its_purpose() {
        assert_eq!(link_message(7, "abc"), b"gameroo-link-key\n7\nabc");
    }
}
