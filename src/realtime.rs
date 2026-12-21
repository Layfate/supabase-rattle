//! Supabase Realtime. (Filled in below.)

use crate::client::Client;

#[derive(Debug, Clone)]
pub struct Realtime {
    client: Client,
}

impl Realtime {
    pub(crate) fn new(client: Client) -> Realtime {
        Realtime { client }
    }

    pub fn client(&self) -> &Client {
        &self.client
    }
}
