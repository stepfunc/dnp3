// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What binding classes hold.
//!
//! A [`Slot`] holds a value configured in place, until the call that starts something on it takes
//! it. A class whose value was taken is a shell: its methods fail with [`ParamError::Consumed`], and
//! its destructor frees it.
//!
//! A [`Config`] holds a value that is only ever copied into what it configures, so it is never
//! taken.

use crate::ffi::ParamError;

pub struct Slot<T>(Option<T>);

impl<T> Slot<T> {
    /// A class instance holding `value`
    pub(crate) fn create(value: T) -> *mut Self {
        Box::into_raw(Box::new(Self(Some(value))))
    }

    /// Free an instance, or its shell
    pub(crate) unsafe fn destroy(instance: *mut Self) {
        if !instance.is_null() {
            drop(Box::from_raw(instance));
        }
    }

    /// The instance, if it still holds its value
    pub(crate) unsafe fn get<'a>(instance: *mut Self) -> Result<&'a mut Self, ParamError> {
        let slot = instance.as_mut().ok_or(ParamError::NullParameter)?;
        if slot.0.is_none() {
            return Err(ParamError::Consumed);
        }
        Ok(slot)
    }

    /// Replace the value with what `change` makes of it
    ///
    /// `change` runs with no borrow of the instance held, since it may call foreign code: a call on
    /// the same instance from inside it finds the slot empty and fails with `Consumed`.
    pub(crate) unsafe fn update(
        instance: *mut Self,
        change: impl FnOnce(T) -> T,
    ) -> Result<(), ParamError> {
        let value = Self::take_from(instance)?;
        let value = change(value);
        if let Some(slot) = instance.as_mut() {
            slot.0 = Some(value);
        }
        Ok(())
    }

    /// Apply `change` to the value, and return what it returns
    ///
    /// `change` runs with the value out of the instance, as in [`Self::update`], since dropping
    /// what it refuses may call foreign code.
    pub(crate) unsafe fn with<R, F: FnOnce(&mut T) -> R>(
        instance: *mut Self,
        change: F,
    ) -> Result<R, ParamError> {
        let mut value = Self::take_from(instance)?;
        let result = change(&mut value);
        if let Some(slot) = instance.as_mut() {
            slot.0 = Some(value);
        }
        Ok(result)
    }

    /// Take the value of a checked instance, leaving a shell
    ///
    /// Check every other argument of the call before taking, so a call that fails takes nothing.
    pub(crate) fn take(&mut self) -> Result<T, ParamError> {
        self.0.take().ok_or(ParamError::Consumed)
    }

    /// Take the value, leaving a shell, for a call with nothing else to check afterwards
    pub(crate) unsafe fn take_from(instance: *mut Self) -> Result<T, ParamError> {
        instance.as_mut().ok_or(ParamError::NullParameter)?.take()
    }
}

pub struct Config<T>(T);

impl<T: Clone> Config<T> {
    /// A class instance holding `value`
    pub(crate) fn create(value: T) -> *mut Self {
        Box::into_raw(Box::new(Self(value)))
    }

    /// Free an instance
    pub(crate) unsafe fn destroy(instance: *mut Self) {
        if !instance.is_null() {
            drop(Box::from_raw(instance));
        }
    }

    /// Replace the value with what `change` makes of it
    pub(crate) unsafe fn update(
        instance: *mut Self,
        change: impl FnOnce(T) -> T,
    ) -> Result<(), ParamError> {
        let config = instance.as_mut().ok_or(ParamError::NullParameter)?;
        config.0 = change(config.0.clone());
        Ok(())
    }

    /// A copy of the value, for whatever it configures
    pub(crate) unsafe fn copy(instance: *const Self) -> Result<T, ParamError> {
        let config = instance.as_ref().ok_or(ParamError::NullParameter)?;
        Ok(config.0.clone())
    }
}
