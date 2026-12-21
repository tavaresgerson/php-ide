//! The Model–View–Update types every component of the interface shares
//! (D33; born with the modeler's table dialog, common since Phase 34.1).
//!
//! A component is its state plus an `update` that takes a [`Msg`] — an
//! [`Msg::Action`] the view produced or an [`Msg::Event`] a service sent
//! back — and returns the effects services must run. The view only draws the
//! state and returns actions; `update` never touches egui, so it is tested
//! without an interface. [`Router`] is the loop between them.
//!
//! The state type itself implements [`Component`]: `update` is a method of
//! the state, which is the shape of D33 (`update(&mut State, Msg)`), with
//! no wrapper type to go through.

/// What reaches `update`: the user's intent or a service's answer.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Msg<A, E> {
    /// From the view.
    Action(A),
    /// From a service.
    Event(E),
}

/// A component in Model–View–Update form. The implementing type is the
/// state.
pub(crate) trait Component {
    /// From the view (a click, a typed value).
    type Action;
    /// From a service (a result, a failure).
    type Event;
    /// Asked of a service (run SQL, open a tab, close the dialog).
    type Effect;

    /// Applies `msg` to the state; the effects for the services to run.
    fn update(&mut self, msg: Msg<Self::Action, Self::Event>) -> Vec<Self::Effect>;
}

/// Routes messages into a component and gathers the effects in order, for
/// the caller to hand to its services after the frame.
pub(crate) struct Router<C: Component> {
    effects: Vec<C::Effect>,
}

impl<C: Component> Default for Router<C> {
    fn default() -> Self {
        Router {
            effects: Vec::new(),
        }
    }
}

impl<C: Component> Router<C> {
    /// Applies the view's actions, in order.
    pub(crate) fn actions(
        &mut self,
        component: &mut C,
        actions: impl IntoIterator<Item = C::Action>,
    ) {
        for action in actions {
            self.effects.extend(component.update(Msg::Action(action)));
        }
    }

    /// Applies a service's event.
    pub(crate) fn event(&mut self, component: &mut C, event: C::Event) {
        self.effects.extend(component.update(Msg::Event(event)));
    }

    /// The effects gathered so far, emptied.
    pub(crate) fn take(&mut self) -> Vec<C::Effect> {
        std::mem::take(&mut self.effects)
    }
}
