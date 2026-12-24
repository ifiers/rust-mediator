use std::sync::Arc;

/// 컴파일 시점 DI의 "꺼내기". [`container!`](crate::container!)가 필드마다 구현하고, 미디에이터 매크로만
/// 처리기·파이프라인 단계·발행 포트를 이것으로 꺼낸다.
///
/// 숨긴 모듈(`mediator::__private`)에 있다. 처리기·어댑터·끝점은 쓰지 않는다: 필요한 포트를 생성자로
/// 받는다(서비스 로케이터 금지).
pub trait Provide<T: ?Sized> {
    /// 등록된 인스턴스를 꺼낸다. 싱글턴이라 같은 `Arc`를 복제해 준다.
    fn provide(&self) -> Arc<T>;
}
