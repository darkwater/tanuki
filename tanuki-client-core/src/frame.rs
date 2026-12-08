use alloc::vec::Vec;
use core::time::Duration;

use tanuki_protocol::{
    CallId, ClientMessage, ClientName, InstanceKey, MAX_FRAME, MethodName, ProviderError, Query,
    RequestId, SessionId, SubscriptionId, Value, decode_messagepack, encode_messagepack,
};

use crate::{Disconnected, FrameError, MessageCore, ReceiveError, Routes, machine::Event};

/// A provider's answer as a frame.
pub struct Returned {
    pub frame: Vec<u8>,
    /// Set if the result couldn't be sent and `frame` carries
    /// `ProviderError::TooLarge` instead; for the caller to log.
    pub replaced: Option<FrameError>,
}

/// The frame level of the sans-io core: [`MessageCore`] plus the MessagePack
/// codec and the [`MAX_FRAME`] check. A request method that fails leaves the
/// state unchanged (only the ID counter advances) and drops the routes
/// handed in.
pub struct ClientCore<R: Routes> {
    messages: MessageCore<R>,
}

fn limited(frame: Vec<u8>) -> Result<Vec<u8>, FrameError> {
    if frame.len() > MAX_FRAME {
        return Err(FrameError::TooLarge { size: frame.len() });
    }
    Ok(frame)
}

fn request_of(message: &ClientMessage) -> Option<RequestId> {
    match message {
        ClientMessage::Provide { request, .. }
        | ClientMessage::Update { request, .. }
        | ClientMessage::Emit { request, .. }
        | ClientMessage::SetOffline { request, .. }
        | ClientMessage::Remove { request, .. }
        | ClientMessage::Call { request, .. }
        | ClientMessage::Subscribe { request, .. }
        | ClientMessage::Unsubscribe { request, .. } => Some(*request),
        ClientMessage::Return { .. } => None,
    }
}

impl<R: Routes> ClientCore<R> {
    /// Returns the core and the encoded hello.
    pub fn new(client: ClientName) -> Result<(Self, Vec<u8>), FrameError> {
        let (messages, hello) = MessageCore::new(client);
        Ok((Self { messages }, limited(encode_messagepack(&hello)?)?))
    }

    #[must_use]
    pub fn session(&self) -> Option<SessionId> {
        self.messages.session()
    }

    /// The layer underneath, e.g. for tests.
    pub fn messages(&mut self) -> &mut MessageCore<R> {
        &mut self.messages
    }

    /// Encodes a message a request method just registered, undoing the
    /// registration if that fails.
    fn frame(&mut self, message: &ClientMessage) -> Result<Vec<u8>, FrameError> {
        encode_messagepack(message)
            .map_err(FrameError::from)
            .and_then(limited)
            .inspect_err(|_| {
                if let Some(request) = request_of(message) {
                    self.messages.rollback(request);
                }
            })
    }

    pub fn provide(
        &mut self,
        key: InstanceKey,
        properties: Value,
        route: R::Request,
        provided: R::Provided,
    ) -> Result<Vec<u8>, FrameError> {
        let message = self.messages.provide(key, properties, route, provided);
        self.frame(&message)
    }

    /// Several provides at once, all or nothing: if any frame can't be sent,
    /// the earlier ones are forgotten too (their routes dropped) and no
    /// frame is returned. Frames come back in the order of `items`.
    pub fn provide_all(
        &mut self,
        items: impl IntoIterator<Item = (InstanceKey, Value, R::Request, R::Provided)>,
    ) -> Result<Vec<Vec<u8>>, FrameError> {
        let mut frames = Vec::new();
        let mut requests = Vec::new();
        for (key, properties, route, provided) in items {
            let message = self.messages.provide(key, properties, route, provided);
            match self.frame(&message) {
                Ok(frame) => {
                    frames.push(frame);
                    requests.extend(request_of(&message));
                }
                Err(error) => {
                    for request in requests {
                        self.messages.rollback(request);
                    }
                    return Err(error);
                }
            }
        }
        Ok(frames)
    }

    pub fn update(
        &mut self,
        key: InstanceKey,
        properties: Value,
        route: R::Request,
    ) -> Result<Vec<u8>, FrameError> {
        let message = self.messages.update(key, properties, route);
        self.frame(&message)
    }

    pub fn emit(
        &mut self,
        key: InstanceKey,
        event: Value,
        route: R::Request,
    ) -> Result<Vec<u8>, FrameError> {
        let message = self.messages.emit(key, event, route);
        self.frame(&message)
    }

    pub fn set_offline(
        &mut self,
        key: InstanceKey,
        route: R::Request,
    ) -> Result<Vec<u8>, FrameError> {
        let message = self.messages.set_offline(key, route);
        self.frame(&message)
    }

    /// Fails with [`FrameError::NotProvided`] if the instance isn't in the
    /// provided table.
    pub fn set_online(
        &mut self,
        key: InstanceKey,
        properties: Value,
        route: R::Request,
    ) -> Result<Vec<u8>, FrameError> {
        let message = self.messages.set_online(key, properties, route)?;
        self.frame(&message)
    }

    pub fn remove(&mut self, key: InstanceKey, route: R::Request) -> Result<Vec<u8>, FrameError> {
        let message = self.messages.remove(key, route);
        self.frame(&message)
    }

    pub fn call(
        &mut self,
        key: InstanceKey,
        method: MethodName,
        args: Value,
        timeout: Option<Duration>,
        route: R::Request,
    ) -> Result<Vec<u8>, FrameError> {
        let message = self.messages.call(key, method, args, timeout, route);
        self.frame(&message)
    }

    pub fn subscribe(
        &mut self,
        query: Query,
        route: R::Request,
        subscription: R::Subscription,
    ) -> Result<(SubscriptionId, Vec<u8>), FrameError> {
        let (id, message) = self.messages.subscribe(query, route, subscription);
        Ok((id, self.frame(&message)?))
    }

    pub fn unsubscribe(
        &mut self,
        subscription: SubscriptionId,
        route: R::Request,
    ) -> Result<Vec<u8>, FrameError> {
        let message = self.messages.unsubscribe(subscription, route);
        self.frame(&message)
    }

    /// A provider's answer to an `Invoke`. Never fails: a result that can't be
    /// sent is replaced by `Err(ProviderError::TooLarge)`.
    #[must_use]
    pub fn ret(&mut self, call: CallId, result: Result<Value, ProviderError>) -> Returned {
        let message = self.messages.ret(call, result);
        match encode_messagepack(&message)
            .map_err(FrameError::from)
            .and_then(limited)
        {
            Ok(frame) => Returned {
                frame,
                replaced: None,
            },
            Err(error) => {
                let message = self.messages.ret(call, Err(ProviderError::TooLarge));
                Returned {
                    // A tiny fixed message; encoding it can't fail in practice.
                    frame: encode_messagepack(&message).unwrap_or_default(),
                    replaced: Some(error),
                }
            }
        }
    }

    /// Decodes a frame and processes the message. On error the frame is
    /// ignored and the state is unchanged.
    pub fn receive(&mut self, frame: &[u8]) -> Result<Event<'_, R>, ReceiveError> {
        let message = decode_messagepack(frame)?;
        Ok(self.messages.receive(message)?)
    }

    #[must_use]
    pub fn disconnected(self) -> Disconnected<R> {
        self.messages.disconnected()
    }
}
