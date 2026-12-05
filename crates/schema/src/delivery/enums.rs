//! 配信APIの列挙の値（GraphQL の enum。サーバーの処理とスキーマの形の両方で使う）。

/// 画像の変換の形式（13-security.md「画像の変換」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    /// 元の画像と同じ形式。
    Original,
    Webp,
}

impl ImageFormat {
    pub const ALL: [Self; 2] = [Self::Original, Self::Webp];

    /// GraphQL の列挙の値。
    pub fn name(self) -> &'static str {
        match self {
            Self::Original => "ORIGINAL",
            Self::Webp => "WEBP",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.name() == name)
    }
}

/// ベクトル検索・キーワード検索が使えるか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    Available,
    /// 予算が尽きている（ベクトル検索だけ）。
    BudgetExhausted,
    /// 使えない（LLMの接続先や拡張がない）。
    Disabled,
}

impl Availability {
    pub const ALL: [Self; 3] = [Self::Available, Self::BudgetExhausted, Self::Disabled];

    /// GraphQL の列挙の値。
    pub fn name(self) -> &'static str {
        match self {
            Self::Available => "AVAILABLE",
            Self::BudgetExhausted => "BUDGET_EXHAUSTED",
            Self::Disabled => "DISABLED",
        }
    }
}

/// 検索の方法。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchMode {
    Hybrid,
    Vector,
    Keyword,
}

impl SearchMode {
    pub const ALL: [Self; 3] = [Self::Hybrid, Self::Vector, Self::Keyword];

    /// GraphQL の列挙の値。
    pub fn name(self) -> &'static str {
        match self {
            Self::Hybrid => "HYBRID",
            Self::Vector => "VECTOR",
            Self::Keyword => "KEYWORD",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.name() == name)
    }
}

/// 回答の状態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerStatus {
    Answered,
    NoInformation,
    /// 本文の途中で規則違反（宣言していない番号の引用）を検知した（ストリーミングだけ。配信した後なので、最終判定で示す）。
    ViolationDetected,
}

impl AnswerStatus {
    pub const ALL: [Self; 3] = [Self::Answered, Self::NoInformation, Self::ViolationDetected];

    /// GraphQL の列挙の値。
    pub fn name(self) -> &'static str {
        match self {
            Self::Answered => "ANSWERED",
            Self::NoInformation => "NO_INFORMATION",
            Self::ViolationDetected => "VIOLATION_DETECTED",
        }
    }
}
