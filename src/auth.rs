//! Supabase Auth (`/auth/v1`), like supabase-go's `Auth` field.
//!
//! ```ignore
//! let session = client.auth().sign_in("ana@example.com", "secret")?;
//! let as_ana = client.with_auth(session.access_token.as_str());
//! let mine = as_ana.from("todos").select("*").execute()?;
//! ```

use crate::client::Client;
use crate::error::{Error, Result};
use crate::http::Method;
use crate::json::Json;

#[derive(Debug, Clone, PartialEq)]
pub struct User {
    pub id: String,
    pub email: Option<String>,
    /// Everything Auth returned, such as `user_metadata` and `created_at`.
    pub raw: Json,
}

impl User {
    pub fn from_json(json: &Json) -> Result<User> {
        match json.str_field("id") {
            Some(id) => Ok(User {
                id,
                email: json.str_field("email"),
                raw: json.clone(),
            }),
            None => Err(Error::Json("the user has no \"id\"".to_string())),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub access_token: String,
    pub refresh_token: String,
    pub token_type: String,
    /// Seconds until `access_token` expires.
    pub expires_in: u64,
    pub user: User,
}

impl Session {
    pub fn from_json(json: &Json) -> Result<Session> {
        let access_token = match json.str_field("access_token") {
            Some(token) => token,
            None => {
                return Err(Error::Json(
                    "the session has no \"access_token\"".to_string(),
                ));
            }
        };
        let user = match json.get("user") {
            Some(user) => User::from_json(user)?,
            None => return Err(Error::Json("the session has no \"user\"".to_string())),
        };
        Ok(Session {
            access_token,
            refresh_token: json.str_field("refresh_token").unwrap_or_default(),
            token_type: json
                .str_field("token_type")
                .unwrap_or_else(|| "bearer".to_string()),
            expires_in: json
                .get("expires_in")
                .and_then(|value| value.as_u64())
                .unwrap_or(0),
            user,
        })
    }
}

/// What sign-up gives: a session at once if email confirmation is off, or
/// only the user if they must confirm first.
#[derive(Debug, Clone, PartialEq)]
pub struct SignUp {
    pub user: User,
    pub session: Option<Session>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Auth {
    client: Client,
}

impl Auth {
    pub(crate) fn new(client: Client) -> Auth {
        Auth { client }
    }

    fn post(&self, path: &str, body: &Json) -> Result<Json> {
        let request = self.client.request(Method::Post, path).json(body);
        request.send()?.error_for_status()?.json()
    }

    /// Creates a user with an email and a password.
    pub fn sign_up(&self, email: &str, password: &str) -> Result<SignUp> {
        self.sign_up_with_data(email, password, Json::object())
    }

    /// Like [`Auth::sign_up`], storing `data` in the user's `user_metadata`.
    pub fn sign_up_with_data(&self, email: &str, password: &str, data: Json) -> Result<SignUp> {
        let body = Json::object()
            .set("email", email)
            .set("password", password)
            .set("data", data);
        let json = self.post("/auth/v1/signup", &body)?;
        if json.get("access_token").is_some() {
            let session = Session::from_json(&json)?;
            Ok(SignUp {
                user: session.user.clone(),
                session: Some(session),
            })
        } else {
            // Without auto-confirm, newer servers send the user alone, and older ones
            // put it under "user".
            let user = match json.get("user") {
                Some(user) => User::from_json(user)?,
                None => User::from_json(&json)?,
            };
            Ok(SignUp {
                user,
                session: None,
            })
        }
    }

    /// Signs in with an email and a password.
    pub fn sign_in(&self, email: &str, password: &str) -> Result<Session> {
        let body = Json::object().set("email", email).set("password", password);
        let json = self.post("/auth/v1/token?grant_type=password", &body)?;
        Session::from_json(&json)
    }

    /// Trades a refresh token for a new session.
    pub fn refresh(&self, refresh_token: &str) -> Result<Session> {
        let body = Json::object().set("refresh_token", refresh_token);
        let json = self.post("/auth/v1/token?grant_type=refresh_token", &body)?;
        Session::from_json(&json)
    }

    /// The user that an access token belongs to.
    pub fn user(&self, access_token: &str) -> Result<User> {
        let request = self
            .client
            .request_as(Method::Get, "/auth/v1/user", access_token);
        let json = request.send()?.error_for_status()?.json()?;
        User::from_json(&json)
    }

    /// Changes the signed-in user, as `Json::object().set("data", ...)` or
    /// `.set("password", ...)`.
    pub fn update_user(&self, access_token: &str, attributes: Json) -> Result<User> {
        let request = self
            .client
            .request_as(Method::Put, "/auth/v1/user", access_token)
            .json(&attributes);
        let json = request.send()?.error_for_status()?.json()?;
        User::from_json(&json)
    }

    /// Ends the session that the access token belongs to.
    pub fn sign_out(&self, access_token: &str) -> Result<()> {
        let request = self
            .client
            .request_as(Method::Post, "/auth/v1/logout", access_token);
        request.send()?.error_for_status()?;
        Ok(())
    }

    /// Emails the user a link to reset their password.
    pub fn reset_password_for_email(&self, email: &str) -> Result<()> {
        self.post("/auth/v1/recover", &Json::object().set("email", email))?;
        Ok(())
    }

    /// Emails the user a magic link to sign in with, creating them if needed.
    pub fn send_magic_link(&self, email: &str) -> Result<()> {
        let body = Json::object().set("email", email).set("create_user", true);
        self.post("/auth/v1/otp", &body)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_session() {
        let json = Json::parse(
            "{\"access_token\":\"a\",\"refresh_token\":\"r\",\"token_type\":\"bearer\",\"expires_in\":3600,\
             \"user\":{\"id\":\"u1\",\"email\":\"ana@example.com\",\"user_metadata\":{}}}",
        )
        .unwrap();
        let session = Session::from_json(&json).unwrap();
        assert_eq!(session.access_token, "a");
        assert_eq!(session.refresh_token, "r");
        assert_eq!(session.expires_in, 3600);
        assert_eq!(session.user.id, "u1");
        assert_eq!(session.user.email.as_deref(), Some("ana@example.com"));
    }

    #[test]
    fn refuses_a_session_without_a_token() {
        let json = Json::parse("{\"user\":{\"id\":\"u1\"}}").unwrap();
        assert!(Session::from_json(&json).is_err());
    }
}
