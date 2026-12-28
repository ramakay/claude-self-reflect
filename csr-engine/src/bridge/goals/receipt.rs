use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Status {
    Met,
    #[serde(rename = "Not met")]
    NotMet,
    Unknown,
}

impl Status {
    pub fn words(self) -> &'static str {
        match self {
            Self::Met => "Met",
            Self::NotMet => "Not met",
            Self::Unknown => "Unknown",
        }
    }
}
