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
use crate::json::{FromJson, Json, ToJson};
use crate::pkce;
use crate::sync::now_seconds;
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

impl User {
    /// The user's phone number, without a `+`, if they have one.
    pub fn phone(&self) -> Option<String> {
        self.raw
            .str_field("phone")
            .filter(|phone| !phone.is_empty())
    }

    pub fn is_anonymous(&self) -> bool {
        self.raw
            .get("is_anonymous")
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
    }

    /// The sign-in methods linked to the user, such as email and GitHub.
    pub fn identities(&self) -> Result<Vec<Identity>> {
        match self.raw.get("identities") {
            Some(Json::Array(_)) => {
                Vec::<Identity>::from_json(self.raw.get("identities").unwrap_or(&Json::Null))
            }
            _ => Ok(Vec::new()),
        }
    }

    /// The user's MFA factors, verified or not.
    pub fn factors(&self) -> Result<Vec<Factor>> {
        match self.raw.get("factors") {
            Some(Json::Array(_)) => {
                Vec::<Factor>::from_json(self.raw.get("factors").unwrap_or(&Json::Null))
            }
            _ => Ok(Vec::new()),
        }
    }
}

/// One way a user can sign in, such as `email` or `github`.
#[derive(Debug, Clone, PartialEq)]
pub struct Identity {
    /// The id to pass to [`Auth::unlink_identity`].
    pub identity_id: String,
    pub provider: String,
    pub email: Option<String>,
    pub raw: Json,
}

impl FromJson for Identity {
    fn from_json(json: &Json) -> Result<Identity> {
        let identity_id = match json.str_field("identity_id") {
            Some(id) => id,
            None => json.field::<String>("id")?,
        };
        Ok(Identity {
            identity_id,
            provider: json.field("provider")?,
            email: json
                .get("identity_data")
                .and_then(|data| data.str_field("email")),
            raw: json.clone(),
        })
    }
}

/// An MFA factor.
#[derive(Debug, Clone, PartialEq)]
pub struct Factor {
    pub id: String,
    /// `"totp"` or `"phone"`.
    pub factor_type: String,
    /// `"verified"` once a code has been checked, else `"unverified"`.
    pub status: String,
    pub friendly_name: Option<String>,
}

impl FromJson for Factor {
    fn from_json(json: &Json) -> Result<Factor> {
        Ok(Factor {
            id: json.field("id")?,
            factor_type: json.field("factor_type")?,
            status: json.field("status")?,
            friendly_name: json.field("friendly_name")?,
        })
    }
}

impl Factor {
    pub fn is_verified(&self) -> bool {
        self.status == "verified"
    }
}

/// A new TOTP factor: show `qr_code` (an SVG) or `uri` to the user, then
/// confirm it with a code from their app.
#[derive(Clone, PartialEq)]
pub struct TotpEnrollment {
    pub id: String,
    pub qr_code: String,
    /// The shared secret, in base32. Treat it like a password.
    pub secret: String,
    /// The `otpauth://` URI that authenticator apps read.
    pub uri: String,
}

impl std::fmt::Debug for TotpEnrollment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TotpEnrollment")
            .field("id", &self.id)
            .field("secret", &"[redacted]")
            .finish()
    }
}

/// How strongly the user has proven who they are (`aal1` = one factor,
/// `aal2` = two).
#[derive(Debug, Clone, PartialEq)]
pub struct AssuranceLevel {
    /// The level of the current session.
    pub current: String,
    /// The level the user could reach: `aal2` if they have a verified factor.
    pub next: String,
    /// How the session was established, as `["password", "totp"]`.
    pub methods: Vec<String>,
}

/// Which sessions [`Auth::sign_out_with_scope`] ends.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SignOutScope {
    /// Every session of the user.
    Global,
    /// Only this one.
    Local,
    /// Every session but this one.
    Others,
}

impl SignOutScope {
    pub fn as_str(&self) -> &'static str {
        match self {
            SignOutScope::Global => "global",
            SignOutScope::Local => "local",
            SignOutScope::Others => "others",
        }
    }
}

/// A signed-in user's tokens. `Debug` prints neither token.
#[derive(Clone, PartialEq)]
pub struct Session {
    pub access_token: String,
    pub refresh_token: String,
    pub token_type: String,
    /// Seconds that `access_token` was valid for when issued.
    pub expires_in: u64,
    /// When `access_token` expires, in seconds since the Unix epoch.
    pub expires_at: u64,
    pub user: User,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("access_token", &"[redacted]")
            .field("refresh_token", &"[redacted]")
            .field("token_type", &self.token_type)
            .field("expires_at", &self.expires_at)
            .field("user_id", &self.user.id)
            .finish()
    }
}

impl Session {
    /// Whether the access token expires within `seconds` from now.
    pub fn expires_within(&self, seconds: u64) -> bool {
        self.expires_at <= now_seconds().saturating_add(seconds)
    }

    /// The access token's claims, such as `sub`, `role`, `aal` and `amr`.
    /// They're decoded, not verified: the server checks the signature.
    pub fn claims(&self) -> Result<Json> {
        jwt_claims(self.access_token.as_str())
    }

    /// Whether the user signed in anonymously.
    pub fn is_anonymous(&self) -> bool {
        self.user.is_anonymous()
    }
}

/// Decodes the claims of a JWT, without checking its signature.
pub fn jwt_claims(token: &str) -> Result<Json> {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return Err(Error::InvalidInput("a JWT has three parts".to_string()));
    }
    match crate::base64::decode(parts[1]) {
        Some(bytes) => Json::parse_bytes(bytes.as_slice()),
        None => Err(Error::InvalidInput(
            "the JWT's claims aren't base64".to_string(),
        )),
    }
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
        let expires_in = json
            .get("expires_in")
            .and_then(|value| value.as_u64())
            .unwrap_or(0);
        // Prefer the server's clock, then the token's own expiry.
        let expires_at = match json.get("expires_at").and_then(|value| value.as_u64()) {
            Some(at) => at,
            None => match jwt_claims(access_token.as_str())
                .ok()
                .and_then(|claims| claims.get("exp").and_then(|exp| exp.as_u64()))
            {
                Some(exp) => exp,
                None => now_seconds().saturating_add(expires_in),
            },
        };
        Ok(Session {
            access_token,
            refresh_token: json.str_field("refresh_token").unwrap_or_default(),
            token_type: json
                .str_field("token_type")
                .unwrap_or_else(|| "bearer".to_string()),
            expires_in,
            expires_at,
            user,
        })
    }
}

impl ToJson for Session {
    fn to_json(&self) -> Json {
        Json::object()
            .set("access_token", self.access_token.as_str())
            .set("refresh_token", self.refresh_token.as_str())
            .set("token_type", self.token_type.as_str())
            .set("expires_in", self.expires_in)
            .set("expires_at", self.expires_at)
            .set("user", self.user.raw.clone())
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

/// How a one-time code reaches a phone.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PhoneChannel {
    Sms,
    Whatsapp,
}

impl PhoneChannel {
    pub fn as_str(&self) -> &'static str {
        match self {
            PhoneChannel::Sms => "sms",
            PhoneChannel::Whatsapp => "whatsapp",
        }
    }
}

/// Which kind of code [`Auth::verify_phone_otp`] checks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PhoneOtpType {
    /// From a sign-up or a sign-in, whichever channel it came by.
    Sms,
    /// From changing the user's phone number.
    PhoneChange,
}

impl PhoneOtpType {
    pub fn as_str(&self) -> &'static str {
        match self {
            PhoneOtpType::Sms => "sms",
            PhoneOtpType::PhoneChange => "phone_change",
        }
    }
}

/// Which identity provider [`Auth::sign_in_with_sso`] uses.
#[derive(Debug, Clone, PartialEq)]
pub enum SsoProvider {
    /// The one that is registered for an email domain, as `"example.com"`.
    Domain(String),
    /// A provider's id.
    Id(String),
}

/// Extras for the calls that send an email or make a user.
#[derive(Clone, PartialEq, Default)]
pub struct AuthOptions {
    /// Where the link in the email leads. It must be on the project's list
    /// of redirect URLs.
    pub redirect_to: Option<String>,
    /// Goes into a new user's `user_metadata`.
    pub data: Option<Json>,
    /// The answer to the CAPTCHA, if the project has one.
    pub captcha_token: Option<String>,
    /// Makes the link come back with a `?code=` for
    /// [`Auth::exchange_code_for_session`], in place of tokens in the URL.
    pub code_verifier: Option<String>,
    /// Refuse to sign in someone who has no account yet.
    pub existing_users_only: bool,
}

/// Hides the CAPTCHA's answer and the PKCE verifier.
impl std::fmt::Debug for AuthOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthOptions")
            .field("redirect_to", &self.redirect_to)
            .field("data", &self.data)
            .field("has_captcha_token", &self.captcha_token.is_some())
            .field("has_code_verifier", &self.code_verifier.is_some())
            .field("existing_users_only", &self.existing_users_only)
            .finish()
    }
}

impl AuthOptions {
    pub fn new() -> AuthOptions {
        AuthOptions::default()
    }

    pub fn redirect_to(mut self, url: &str) -> AuthOptions {
        self.redirect_to = Some(url.to_string());
        self
    }

    pub fn data(mut self, data: Json) -> AuthOptions {
        self.data = Some(data);
        self
    }

    pub fn captcha_token(mut self, token: &str) -> AuthOptions {
        self.captcha_token = Some(token.to_string());
        self
    }

    /// Uses PKCE. Keep `verifier` until the user comes back. See [`crate::pkce`].
    pub fn pkce(mut self, verifier: &str) -> AuthOptions {
        self.code_verifier = Some(verifier.to_string());
        self
    }

    pub fn existing_users_only(mut self) -> AuthOptions {
        self.existing_users_only = true;
        self
    }

    /// `path`, with the redirect in its query, where Auth looks for it.
    fn path(&self, path: &str) -> String {
        match &self.redirect_to {
            Some(url) => format!("{}?redirect_to={}", path, encode_component(url.as_str())),
            None => path.to_string(),
        }
    }

    fn add_captcha(&self, body: Json) -> Json {
        match &self.captcha_token {
            Some(token) => body.set(
                "gotrue_meta_security",
                Json::object().set("captcha_token", token.as_str()),
            ),
            None => body,
        }
    }

    fn add_pkce(&self, body: Json) -> Json {
        match &self.code_verifier {
            Some(verifier) => body
                .set("code_challenge", pkce::code_challenge(verifier.as_str()))
                .set("code_challenge_method", "s256"),
            None => body,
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
        self.sign_up_with(email, password, &AuthOptions::new().data(data))
    }

    /// Like [`Auth::sign_up`], with a redirect, metadata, a CAPTCHA or PKCE.
    pub fn sign_up_with(
        &self,
        email: &str,
        password: &str,
        options: &AuthOptions,
    ) -> Result<SignUp> {
        let body = Json::object().set("email", email).set("password", password);
        self.create_user(options.add_pkce(body), options)
    }

    /// Creates a user with a phone number, as `"+4712345678"`, and a password.
    /// If the project confirms numbers, Auth sends a code for
    /// [`Auth::verify_phone_otp`].
    pub fn sign_up_with_phone(
        &self,
        phone: &str,
        password: &str,
        channel: PhoneChannel,
        options: &AuthOptions,
    ) -> Result<SignUp> {
        let body = Json::object()
            .set("phone", phone)
            .set("password", password)
            .set("channel", channel.as_str());
        self.create_user(body, options)
    }

    fn create_user(&self, body: Json, options: &AuthOptions) -> Result<SignUp> {
        let data = match &options.data {
            Some(data) => data.clone(),
            None => Json::object(),
        };
        let body = options.add_captcha(body.set("data", data));
        let json = self.post(options.path("/auth/v1/signup").as_str(), &body)?;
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

    /// Like [`Auth::sign_in`], for a project with a CAPTCHA. The other options
    /// don't apply.
    pub fn sign_in_with(
        &self,
        email: &str,
        password: &str,
        options: &AuthOptions,
    ) -> Result<Session> {
        let body = Json::object().set("email", email).set("password", password);
        let json = self.post(
            "/auth/v1/token?grant_type=password",
            &options.add_captcha(body),
        )?;
        Session::from_json(&json)
    }

    /// Signs in with a phone number and a password.
    pub fn sign_in_with_phone(&self, phone: &str, password: &str) -> Result<Session> {
        let body = Json::object().set("phone", phone).set("password", password);
        let json = self.post("/auth/v1/token?grant_type=password", &body)?;
        Session::from_json(&json)
    }

    /// Signs in with an OpenID Connect ID token that the app got by itself, as
    /// from Google's or Apple's own sign-in. `nonce` is the one that the token
    /// was asked for with, and `access_token` the provider's, if its ID token
    /// has an `at_hash`.
    pub fn sign_in_with_id_token(
        &self,
        provider: &str,
        id_token: &str,
        access_token: Option<&str>,
        nonce: Option<&str>,
    ) -> Result<Session> {
        let mut body = Json::object()
            .set("provider", provider)
            .set("id_token", id_token);
        if let Some(access_token) = access_token {
            body = body.set("access_token", access_token);
        }
        if let Some(nonce) = nonce {
            body = body.set("nonce", nonce);
        }
        let json = self.post("/auth/v1/token?grant_type=id_token", &body)?;
        Session::from_json(&json)
    }

    /// Signs in with a message that the user's wallet has signed. `chain` is
    /// `"ethereum"` (the signature in hex) or `"solana"` (in base64url).
    pub fn sign_in_with_web3(
        &self,
        chain: &str,
        message: &str,
        signature: &str,
    ) -> Result<Session> {
        let body = Json::object()
            .set("chain", chain)
            .set("message", message)
            .set("signature", signature);
        let json = self.post("/auth/v1/token?grant_type=web3", &body)?;
        Session::from_json(&json)
    }

    /// The URL to send a user to, to sign in with their company's SAML
    /// identity provider. Uses the options' redirect, CAPTCHA and PKCE.
    pub fn sign_in_with_sso(
        &self,
        provider: &SsoProvider,
        options: &AuthOptions,
    ) -> Result<String> {
        let mut body = Json::object().set("skip_http_redirect", true);
        body = match provider {
            SsoProvider::Domain(domain) => body.set("domain", domain.as_str()),
            SsoProvider::Id(id) => body.set("provider_id", id.as_str()),
        };
        if let Some(url) = &options.redirect_to {
            body = body.set("redirect_to", url.as_str());
        }
        let body = options.add_captcha(options.add_pkce(body));
        self.post("/auth/v1/sso", &body)?.field("url")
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

    /// Ends every session of the user that the access token belongs to.
    pub fn sign_out(&self, access_token: &str) -> Result<()> {
        self.sign_out_with_scope(access_token, SignOutScope::Global)
    }

    pub fn sign_out_with_scope(&self, access_token: &str, scope: SignOutScope) -> Result<()> {
        let path = format!("/auth/v1/logout?scope={}", scope.as_str());
        let request = self
            .client
            .request_as(Method::Post, path.as_str(), access_token);
        self.client.execute(request)?.error_for_status()?;
        Ok(())
    }

    /// Signs in as a new anonymous user, who can later add an email or link
    /// an identity to keep their data. The project must allow anonymous
    /// sign-ins. `data` goes into `user_metadata`.
    pub fn sign_in_anonymously(&self, data: Json, captcha_token: Option<&str>) -> Result<Session> {
        let mut body = Json::object().set("data", data);
        if let Some(captcha_token) = captcha_token {
            body = body.set(
                "gotrue_meta_security",
                Json::object().set("captcha_token", captcha_token),
            );
        }
        let json = self.post("/auth/v1/signup", &body)?;
        Session::from_json(&json)
    }

    /// The URL to send a signed-in user to, to link an OAuth identity to
    /// their account. The project must allow manual linking.
    pub fn link_identity(
        &self,
        access_token: &str,
        provider: &str,
        redirect_to: Option<&str>,
        scopes: Option<&str>,
    ) -> Result<String> {
        let mut pairs = vec![
            ("provider".to_string(), provider.to_string()),
            ("skip_http_redirect".to_string(), "true".to_string()),
        ];
        if let Some(redirect_to) = redirect_to {
            pairs.push(("redirect_to".to_string(), redirect_to.to_string()));
        }
        if let Some(scopes) = scopes {
            pairs.push(("scopes".to_string(), scopes.to_string()));
        }
        let path = format!(
            "/auth/v1/user/identities/authorize?{}",
            query_string(&pairs)
        );
        let request = self
            .client
            .request_as(Method::Get, path.as_str(), access_token);
        let json = self.client.execute(request)?.error_for_status()?.json()?;
        json.field("url")
    }

    /// Removes an identity from the signed-in user. A user must keep at
    /// least one.
    pub fn unlink_identity(&self, access_token: &str, identity_id: &str) -> Result<()> {
        let path = format!("/auth/v1/user/identities/{}", encode_component(identity_id));
        let request = self
            .client
            .request_as(Method::Delete, path.as_str(), access_token);
        self.client.execute(request)?.error_for_status()?;
        Ok(())
    }

    /// Multi-factor authentication.
    pub fn mfa(&self) -> Mfa {
        Mfa {
            client: self.client.clone(),
        }
    }

    /// Emails the user a link to reset their password.
    pub fn reset_password_for_email(&self, email: &str) -> Result<()> {
        self.reset_password_for_email_with(email, &AuthOptions::new())
    }

    /// Like [`Auth::reset_password_for_email`], with a redirect, a CAPTCHA or PKCE.
    pub fn reset_password_for_email_with(&self, email: &str, options: &AuthOptions) -> Result<()> {
        let body = options.add_pkce(Json::object().set("email", email));
        self.post(
            options.path("/auth/v1/recover").as_str(),
            &options.add_captcha(body),
        )?;
        Ok(())
    }

    /// Emails the user a magic link to sign in with, creating them if needed.
    pub fn send_magic_link(&self, email: &str) -> Result<()> {
        self.send_magic_link_with(email, &AuthOptions::new())
    }

    /// Like [`Auth::send_magic_link`], with any [`AuthOptions`].
    pub fn send_magic_link_with(&self, email: &str, options: &AuthOptions) -> Result<()> {
        let body = options.add_pkce(Json::object().set("email", email));
        self.send_otp(body, options)
    }

    /// Sends a one-time code to a phone, creating the user if needed. Check it
    /// with [`Auth::verify_phone_otp`].
    pub fn send_phone_otp(
        &self,
        phone: &str,
        channel: PhoneChannel,
        options: &AuthOptions,
    ) -> Result<()> {
        let body = Json::object()
            .set("phone", phone)
            .set("channel", channel.as_str());
        self.send_otp(body, options)
    }

    fn send_otp(&self, body: Json, options: &AuthOptions) -> Result<()> {
        let mut body = body.set("create_user", !options.existing_users_only);
        if let Some(data) = &options.data {
            body = body.set("data", data.clone());
        }
        self.post(
            options.path("/auth/v1/otp").as_str(),
            &options.add_captcha(body),
        )?;
        Ok(())
    }

    /// Sends the email of a sign-up or an email change again: `kind` is
    /// [`OtpType::Signup`] or [`OtpType::EmailChange`].
    pub fn resend(&self, email: &str, kind: OtpType, options: &AuthOptions) -> Result<()> {
        let body = Json::object()
            .set("email", email)
            .set("type", kind.as_str());
        let body = options.add_pkce(body);
        self.post(
            options.path("/auth/v1/resend").as_str(),
            &options.add_captcha(body),
        )?;
        Ok(())
    }

    /// Sends the code of a phone sign-up or a phone change again.
    pub fn resend_to_phone(
        &self,
        phone: &str,
        kind: PhoneOtpType,
        options: &AuthOptions,
    ) -> Result<()> {
        let body = Json::object()
            .set("phone", phone)
            .set("type", kind.as_str());
        self.post("/auth/v1/resend", &options.add_captcha(body))?;
        Ok(())
    }

    /// Sends the signed-in user a code that proves it is still them. Pass it
    /// to [`Auth::update_user`] as `nonce` along with a new `password`, if the
    /// project asks for that.
    pub fn reauthenticate(&self, access_token: &str) -> Result<()> {
        let request = self
            .client
            .request_as(Method::Get, "/auth/v1/reauthenticate", access_token);
        self.client.execute(request)?.error_for_status()?;
        Ok(())
    }

    /// Checks a code that was sent to a phone, and signs the user in.
    pub fn verify_phone_otp(
        &self,
        phone: &str,
        token: &str,
        kind: PhoneOtpType,
    ) -> Result<Session> {
        let body = Json::object()
            .set("phone", phone)
            .set("token", token)
            .set("type", kind.as_str());
        let json = self.post("/auth/v1/verify", &body)?;
        Session::from_json(&json)
    }

    /// Checks the `token_hash` from a link in your own email template, or from
    /// [`AuthAdmin::generate_link`], and signs the user in.
    pub fn verify_token_hash(&self, token_hash: &str, kind: OtpType) -> Result<Session> {
        let body = Json::object()
            .set("token_hash", token_hash)
            .set("type", kind.as_str());
        let json = self.post("/auth/v1/verify", &body)?;
        Session::from_json(&json)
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

/// Multi-factor authentication with TOTP apps. Every call acts as the
/// signed-in user whose access token it gets.
#[derive(Debug, Clone)]
pub struct Mfa {
    client: Client,
}

impl Mfa {
    fn call(&self, method: Method, path: &str, token: &str, body: Option<&Json>) -> Result<Json> {
        let request = self.client.request_as(method, path, token);
        let request = match body {
            Some(body) => request.json(body),
            None => request,
        };
        let response = self.client.execute(request)?.error_for_status()?;
        if response.body.is_empty() {
            Ok(Json::Null)
        } else {
            response.json()
        }
    }

    fn factor_path(factor_id: &str, action: &str) -> String {
        format!("/auth/v1/factors/{}{}", encode_component(factor_id), action)
    }

    /// Adds an unverified TOTP factor. It counts once [`Mfa::verify`]
    /// accepts a code from it.
    pub fn enroll_totp(
        &self,
        access_token: &str,
        friendly_name: Option<&str>,
        issuer: Option<&str>,
    ) -> Result<TotpEnrollment> {
        let mut body = Json::object().set("factor_type", "totp");
        if let Some(name) = friendly_name {
            body = body.set("friendly_name", name);
        }
        if let Some(issuer) = issuer {
            body = body.set("issuer", issuer);
        }
        let json = self.call(Method::Post, "/auth/v1/factors", access_token, Some(&body))?;
        let totp = match json.get("totp") {
            Some(totp) => totp.clone(),
            None => return Err(Error::Json("the enrollment has no \"totp\"".to_string())),
        };
        Ok(TotpEnrollment {
            id: json.field("id")?,
            qr_code: totp.field("qr_code")?,
            secret: totp.field("secret")?,
            uri: totp.field("uri")?,
        })
    }

    /// Starts a check of a factor. Returns the challenge's id.
    pub fn challenge(&self, access_token: &str, factor_id: &str) -> Result<String> {
        let path = Mfa::factor_path(factor_id, "/challenge");
        let json = self.call(
            Method::Post,
            path.as_str(),
            access_token,
            Some(&Json::object()),
        )?;
        json.field("id")
    }

    /// Checks a code against a challenge. On success the session is `aal2`,
    /// and the returned session replaces the old one.
    pub fn verify(
        &self,
        access_token: &str,
        factor_id: &str,
        challenge_id: &str,
        code: &str,
    ) -> Result<Session> {
        let path = Mfa::factor_path(factor_id, "/verify");
        let body = Json::object()
            .set("challenge_id", challenge_id)
            .set("code", code);
        let json = self.call(Method::Post, path.as_str(), access_token, Some(&body))?;
        Session::from_json(&json)
    }

    /// [`Mfa::challenge`] then [`Mfa::verify`].
    pub fn challenge_and_verify(
        &self,
        access_token: &str,
        factor_id: &str,
        code: &str,
    ) -> Result<Session> {
        let challenge_id = self.challenge(access_token, factor_id)?;
        self.verify(access_token, factor_id, challenge_id.as_str(), code)
    }

    /// Removes a factor. Removing a verified one needs an `aal2` session.
    pub fn unenroll(&self, access_token: &str, factor_id: &str) -> Result<()> {
        let path = Mfa::factor_path(factor_id, "");
        self.call(Method::Delete, path.as_str(), access_token, None)?;
        Ok(())
    }

    /// The user's factors.
    pub fn list_factors(&self, access_token: &str) -> Result<Vec<Factor>> {
        Auth::new(self.client.clone()).user(access_token)?.factors()
    }

    /// The session's assurance level, and the level the user could reach.
    pub fn assurance_level(&self, access_token: &str) -> Result<AssuranceLevel> {
        let claims = jwt_claims(access_token)?;
        let current = claims
            .str_field("aal")
            .unwrap_or_else(|| "aal1".to_string());
        let mut methods = Vec::new();
        if let Some(Json::Array(entries)) = claims.get("amr") {
            for entry in entries.iter() {
                if let Some(method) = entry.str_field("method") {
                    methods.push(method);
                }
            }
        }
        let verified = self
            .list_factors(access_token)?
            .iter()
            .any(|factor| factor.is_verified());
        let next = if verified { "aal2" } else { "aal1" };
        Ok(AssuranceLevel {
            current,
            next: next.to_string(),
            methods,
        })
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

    /// Deletes the user but keeps a row with a hash of their id, so other tables
    /// can still refer to it. It can't be undone.
    pub fn soft_delete_user(&self, id: &str) -> Result<()> {
        let body = Json::object().set("should_soft_delete", true);
        self.call(
            Method::Delete,
            AuthAdmin::user_path(id).as_str(),
            Some(&body),
        )?;
        Ok(())
    }

    /// Makes an email link without sending it: `kind` is `"signup"`,
    /// `"invite"`, `"magiclink"`, `"recovery"`, `"email_change_current"` or
    /// `"email_change_new"`. The answer has `action_link` and the user.
    pub fn generate_link(&self, kind: &str, email: &str, options: Json) -> Result<Json> {
        let mut body = Json::object().set("type", kind).set("email", email);
        if let Json::Object(pairs) = options {
            for pair in pairs.into_iter() {
                body = body.set(pair.0.as_str(), pair.1);
            }
        }
        self.call(Method::Post, "/auth/v1/admin/generate_link", Some(&body))
    }

    /// Removes an MFA factor from any user, as when they lose their device.
    pub fn delete_factor(&self, user_id: &str, factor_id: &str) -> Result<()> {
        let path = format!(
            "{}/factors/{}",
            AuthAdmin::user_path(user_id),
            encode_component(factor_id)
        );
        self.call(Method::Delete, path.as_str(), None)?;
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
