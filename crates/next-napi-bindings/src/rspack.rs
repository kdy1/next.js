use std::{fs, path::PathBuf};

use napi::bindgen_prelude::*;
use napi_derive::napi;
use next_static_analysis::{edge_runtime, module_exports};

use crate::next_api::utils::{NapiIssueSourceRange, NapiSourcePos};

pub struct FinderTask {
    pub resource_path: Option<String>,
}

impl Task for FinderTask {
    type Output = Vec<String>;
    type JsValue = Vec<String>;

    fn compute(&mut self) -> napi::Result<Self::Output> {
        let resource_path = PathBuf::from(self.resource_path.take().unwrap());
        let src = fs::read_to_string(&resource_path)
            .map_err(|e| napi::Error::from_reason(e.to_string()))?;
        let lang = module_exports::lang_for_path(&resource_path.to_string_lossy());

        module_exports::module_named_exports(&src, lang).map_err(|e| {
            napi::Error::from_reason(format!("{}: {e}", resource_path.to_string_lossy()))
        })
    }

    fn resolve(&mut self, _env: Env, result: Self::Output) -> napi::Result<Self::JsValue> {
        Ok(result)
    }
}

#[napi(ts_return_type = "Promise<string[]>")]
pub fn get_module_named_exports(resource_path: String) -> AsyncTask<FinderTask> {
    AsyncTask::new(FinderTask {
        resource_path: Some(resource_path),
    })
}

#[napi(object, object_from_js = false)]
pub struct NapiSourceDiagnostic {
    pub severity: &'static str,
    pub message: String,
    pub loc: NapiIssueSourceRange,
}

pub struct AnalyzeTask {
    pub source: Option<String>,
    pub is_production: bool,
}

impl Task for AnalyzeTask {
    type Output = Vec<NapiSourceDiagnostic>;
    type JsValue = Vec<NapiSourceDiagnostic>;

    fn compute(&mut self) -> Result<Self::Output> {
        let source = self.source.take().unwrap();
        let diagnostics = edge_runtime::warn_for_edge_runtime(&source, self.is_production)
            .map_err(|e| napi::Error::from_reason(e.to_string()))?;
        Ok(diagnostics
            .into_iter()
            .map(|diagnostic| NapiSourceDiagnostic {
                severity: match diagnostic.severity {
                    edge_runtime::Severity::Warning => "Warning",
                    edge_runtime::Severity::Error => "Error",
                },
                message: diagnostic.message,
                loc: NapiIssueSourceRange {
                    start: NapiSourcePos {
                        line: diagnostic.start.line,
                        column: diagnostic.start.column,
                    },
                    end: NapiSourcePos {
                        line: diagnostic.end.line,
                        column: diagnostic.end.column,
                    },
                },
            })
            .collect())
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output)
    }
}

#[napi(ts_return_type = "Promise<NapiSourceDiagnostic[]>")]
pub fn warn_for_edge_runtime(source: String, is_production: bool) -> AsyncTask<AnalyzeTask> {
    AsyncTask::new(AnalyzeTask {
        source: Some(source),
        is_production,
    })
}
