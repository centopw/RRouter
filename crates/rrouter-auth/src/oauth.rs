#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RefreshBody {
    Json,
    Form,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefreshSpec {
    pub token_url: &'static str,
    pub client_id: &'static str,
    pub client_secret: Option<&'static str>,
    pub body: RefreshBody,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginFlow {
    Pkce(PkceFlow),
    DeviceCode(DeviceFlow),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PkceFlow {
    pub client_id: &'static str,
    pub client_secret: Option<&'static str>,
    pub authorize_url: &'static str,
    pub token_url: &'static str,
    pub scope: &'static str,
    pub fixed_port: Option<u16>,
    pub redirect_host: &'static str,
    pub callback_path: &'static str,
    pub extra_params: &'static [(&'static str, &'static str)],
    pub send_state: bool,
    pub body: RefreshBody,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceFlow {
    pub client_id: &'static str,
    pub device_code_url: &'static str,
    pub token_url: &'static str,
    pub scope: &'static str,
    pub pkce: bool,
}

impl LoginFlow {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Pkce(_) => "pkce",
            Self::DeviceCode(_) => "device_code",
        }
    }
}
