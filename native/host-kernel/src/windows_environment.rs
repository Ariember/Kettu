//! Read the two environment keys without launching a shell or expanding values.
use std::io;

use napi::bindgen_prelude::{AsyncTask, Env, Result, Task};
use napi_derive::napi;
use winreg::enums::{
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, REG_EXPAND_SZ, REG_SZ,
};
use winreg::types::FromRegValue;
use winreg::{RegKey, RegValue};

#[napi(object, object_from_js = false)]
pub struct RegistryValue {
    pub name: String,
    pub value: String,
    pub expand: bool,
}

#[napi(object, object_from_js = false)]
pub struct RegistryEnvironment {
    pub system: Vec<RegistryValue>,
    pub user: Vec<RegistryValue>,
}

fn variable(name: String, raw: RegValue) -> io::Result<Option<RegistryValue>> {
    if name.is_empty() || !matches!(raw.vtype, REG_SZ | REG_EXPAND_SZ) {
        return Ok(None);
    }
    Ok(Some(RegistryValue {
        name,
        value: String::from_reg_value(&raw)?,
        expand: raw.vtype == REG_EXPAND_SZ,
    }))
}

fn read_key(root: RegKey, path: &str) -> io::Result<Vec<RegistryValue>> {
    let key = match root.open_subkey_with_flags(path, KEY_QUERY_VALUE) {
        Ok(key) => key,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut values = Vec::new();
    for entry in key.enum_values() {
        let (name, raw) = entry?;
        if let Some(value) = variable(name, raw)? {
            values.push(value);
        }
    }
    Ok(values)
}

pub struct EnvironmentTask;

#[napi]
pub fn windows_environment() -> AsyncTask<EnvironmentTask> {
    AsyncTask::new(EnvironmentTask)
}

impl Task for EnvironmentTask {
    type Output = RegistryEnvironment;
    type JsValue = RegistryEnvironment;

    fn compute(&mut self) -> Result<Self::Output> {
        Ok(RegistryEnvironment {
            system: read_key(
                RegKey::predef(HKEY_LOCAL_MACHINE),
                r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
            )?,
            user: read_key(RegKey::predef(HKEY_CURRENT_USER), "Environment")?,
        })
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use winreg::types::ToRegValue;

    #[test]
    fn preserves_unexpanded_strings_and_ignores_other_values() {
        let name = "Path".to_string();
        let text = "%USERPROFILE%\\\u{5de5}\u{5177}";
        let mut raw = text.to_reg_value();
        raw.vtype = REG_EXPAND_SZ;
        let value = variable(name.clone(), raw).unwrap().unwrap();
        assert!(value.expand);
        assert_eq!(value.value, text);
        let empty = variable(name.clone(), "".to_reg_value()).unwrap().unwrap();
        assert!(!empty.expand);
        assert!(empty.value.is_empty());
        assert!(
            variable(String::new(), text.to_reg_value())
                .unwrap()
                .is_none()
        );
        assert!(variable(name, 1u32.to_reg_value()).unwrap().is_none());
    }
}
