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
use crate::json::{FromJson, Json};
use crate::pkce;
use crate::url::{encode_component, query_string};

#[derive(Debug, Clone, PartialEq)]
pub struct User {
    pub id: String,
    pub email: Option<String>,
    /// Everything Auth returned, such as `user_metadata` and `created_at`.
    pub raw: Json,
}

impl FromJson for User {
    fn from_json(json: &Json) -> Result<User> {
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

impl FromJson for Session {
    fn from_json(json: &Json) -> Result<Session> {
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

/// Which kind of one-time code [`Auth::verify_otp`] checks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OtpType {
    /// A code from `send_magic_link` or an email sign-in.
    Email,
    Signup,
    Magiclink,
    Recovery,
    Invite,
    EmailChange,
}

impl OtpType {
    pub fn as_str(&self) -> &'static str {
        match self {
            OtpType::Email => "email",
            OtpType::Signup => "signup",
            OtpType::Magiclink => "magiclink",
            OtpType::Recovery => "recovery",
            OtpType::Invite => "invite",
            OtpType::EmailChange => "email_change",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Auth {
    client: Client,
}

impl Auth {
    pub(crate) fn new(client: Client) -> Auth {
        Auth { client }
    }

    fn post(&self, path: &str, body: &Json) -> Result<Json> {
        let request = self.client.request(Method::Post, path).json(body);
        self.client.execute(request)?.error_for_status()?.json()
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
        let json = self.client.execute(request)?.error_for_status()?.json()?;
        User::from_json(&json)
    }

    /// Changes the signed-in user, as `Json::object().set("data", ...)` or
    /// `.set("password", ...)`.
    pub fn update_user(&self, access_token: &str, attributes: Json) -> Result<User> {
        let request = self
            .client
            .request_as(Method::Put, "/auth/v1/user", access_token)
            .json(&attributes);
        let json = self.client.execute(request)?.error_for_status()?.json()?;
        User::from_json(&json)
    }

    /// Ends the session that the access token belongs to.
    pub fn sign_out(&self, access_token: &str) -> Result<()> {
        let request = self
            .client
            .request_as(Method::Post, "/auth/v1/logout", access_token);
        self.client.execute(request)?.error_for_status()?;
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

    /// Checks a one-time code that was emailed to the user, and signs them in.
    pub fn verify_otp(&self, email: &str, token: &str, kind: OtpType) -> Result<Session> {
        let body = Json::object()
            .set("email", email)
            .set("token", token)
            .set("type", kind.as_str());
        let json = self.post("/auth/v1/verify", &body)?;
        Session::from_json(&json)
    }

    fn authorize_url(&self, pairs: Vec<(String, String)>) -> String {
        format!(
            "{}/auth/v1/authorize?{}",
            self.client.url(),
            query_string(&pairs)
        )
    }

    /// The URL to send a user to, to sign in with an OAuth provider such as
    /// `"github"` or `"google"`. Auth sends them back to `redirect_to` with the
    /// session in the URL's fragment. It makes no request. For a server, prefer
    /// [`Auth::sign_in_with_provider_pkce`].
    pub fn sign_in_with_provider(
        &self,
        provider: &str,
        redirect_to: Option<&str>,
        scopes: Option<&str>,
    ) -> String {
        let mut pairs = vec![("provider".to_string(), provider.to_string())];
        if let Some(redirect_to) = redirect_to {
            pairs.push(("redirect_to".to_string(), redirect_to.to_string()));
        }
        if let Some(scopes) = scopes {
            pairs.push(("scopes".to_string(), scopes.to_string()));
        }
        self.authorize_url(pairs)
    }

    /// Like [`Auth::sign_in_with_provider`], with PKCE: Auth sends the user
    /// back with a `?code=` that only the holder of `code_verifier` can trade
    /// in, with [`Auth::exchange_code_for_session`]. See [`crate::pkce`].
    pub fn sign_in_with_provider_pkce(
        &self,
        provider: &str,
        redirect_to: &str,
        code_verifier: &str,
    ) -> String {
        let pairs = vec![
            ("provider".to_string(), provider.to_string()),
            ("redirect_to".to_string(), redirect_to.to_string()),
            (
                "code_challenge".to_string(),
                pkce::code_challenge(code_verifier),
            ),
            ("code_challenge_method".to_string(), "s256".to_string()),
        ];
        self.authorize_url(pairs)
    }

    /// Trades the `code` from a PKCE redirect for a session.
    pub fn exchange_code_for_session(&self, code: &str, code_verifier: &str) -> Result<Session> {
        let body = Json::object()
            .set("auth_code", code)
            .set("code_verifier", code_verifier);
        let json = self.post("/auth/v1/token?grant_type=pkce", &body)?;
        Session::from_json(&json)
    }

    /// User management, for a client made with the service-role key. Never
    /// ship that key to users.
    pub fn admin(&self) -> AuthAdmin {
        AuthAdmin {
            client: self.client.clone(),
        }
    }
}

/// The admin half of Auth (`/auth/v1/admin`), which needs the service-role key.
#[derive(Debug, Clone)]
pub struct AuthAdmin {
    client: Client,
}

impl AuthAdmin {
    fn call(&self, method: Method, path: &str, body: Option<&Json>) -> Result<Json> {
        let request = self.client.request(method, path);
        let request = match body {
            Some(body) => request.json(body),
            None => request,
        };
        self.client.execute(request)?.error_for_status()?.json()
    }

    fn user_path(id: &str) -> String {
        format!("/auth/v1/admin/users/{}", encode_component(id))
    }

    /// Emails an invitation, and creates the user.
    pub fn invite_user_by_email(&self, email: &str) -> Result<User> {
        let body = Json::object().set("email", email);
        let json = self.call(Method::Post, "/auth/v1/invite", Some(&body))?;
        User::from_json(&json)
    }

    /// Creates a user with any attributes, as
    /// `Json::object().set("email", ..).set("password", ..).set("email_confirm", true)`.
    pub fn create_user(&self, attributes: Json) -> Result<User> {
        let json = self.call(Method::Post, "/auth/v1/admin/users", Some(&attributes))?;
        User::from_json(&json)
    }

    /// One page of users. Pages start at 1.
    pub fn list_users(&self, page: u64, per_page: u64) -> Result<Vec<User>> {
        let path = format!("/auth/v1/admin/users?page={}&per_page={}", page, per_page);
        let json = self.call(Method::Get, path.as_str(), None)?;
        match json.get("users") {
            Some(users) => Vec::<User>::from_json(users),
            None => Err(Error::Json("the answer has no \"users\"".to_string())),
        }
    }

    pub fn get_user(&self, id: &str) -> Result<User> {
        let json = self.call(Method::Get, AuthAdmin::user_path(id).as_str(), None)?;
        User::from_json(&json)
    }

    pub fn update_user(&self, id: &str, attributes: Json) -> Result<User> {
        let json = self.call(
            Method::Put,
            AuthAdmin::user_path(id).as_str(),
            Some(&attributes),
        )?;
        User::from_json(&json)
    }

    pub fn delete_user(&self, id: &str) -> Result<()> {
        self.call(Method::Delete, AuthAdmin::user_path(id).as_str(), None)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Client;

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
    fn builds_oauth_urls() {
        let client = Client::new("http://localhost:54321", "anon").unwrap();
        assert_eq!(
            client
                .auth()
                .sign_in_with_provider("github", Some("http://localhost:3000/cb"), None),
            "http://localhost:54321/auth/v1/authorize?provider=github&redirect_to=http%3A%2F%2Flocalhost%3A3000%2Fcb"
        );
        let url = client.auth().sign_in_with_provider_pkce(
            "google",
            "http://app/cb",
            "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk",
        );
        assert!(url.ends_with(
            "&code_challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM&code_challenge_method=s256"
        ));
    }

    #[test]
    fn refuses_a_session_without_a_token() {
        let json = Json::parse("{\"user\":{\"id\":\"u1\"}}").unwrap();
        assert!(Session::from_json(&json).is_err());
    }
}
