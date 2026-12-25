#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioContentPlaybackType {
    Music,
    Sound,
    ConcurrentMusic,
}

#[allow(clippy::to_string_trait_impl)]
impl ToString for AudioContentPlaybackType {
    fn to_string(&self) -> String {
        match self {
            Self::Music => "music",
            Self::Sound => "sound",
            Self::ConcurrentMusic => "concurrentmusic",
        }
        .into()
    }
}
