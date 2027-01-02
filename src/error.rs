use std::fmt;

/// 모양 검사([`Request::validate`](crate::Request::validate))가 거절한 이유.
/// 앱 오류 타입은 `From<Invalid>`를 구현한다([`ValidateBehavior`](crate::ValidateBehavior)가 쓴다).
///
/// 이유는 앱 오류의 문구를 거쳐 기록될 수 있다. 요청에 든 값을 넣지 않는다.
///
/// 커널이 아는 오류는 이것 하나다. 앱 오류의 종류는 앱이 정한다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invalid(pub String);

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid request: {}", self.0)
    }
}

impl std::error::Error for Invalid {}
