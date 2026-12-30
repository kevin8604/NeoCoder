//! Normalize provider-specific responses before publishing them to the webview.
use super::*;

pub(super) fn mr(v: Value) -> Value {
    let state = match v["state"].as_str() {
        Some("opened") => "open",
        Some("merged" | "closed") => "closed",
        _ => "unknown",
    };
    let count = v["changes_count"]
        .as_str()
        .and_then(|s| s.trim_end_matches('+').parse::<usize>().ok());
    json!({"number":v["iid"],"title":v["title"],"user":{"login":v["author"]["username"]},
        "head":{"sha":v["sha"],"label":v["source_branch"]},"base":{"ref":v["target_branch"]},
        "state":state,"merged":v["state"]=="merged","draft":v["draft"],"body":v["description"],
        "changed_files":count,"pipeline":v["head_pipeline"],"source":v["source_project_id"],"target":v["target_project_id"]})
}

pub(super) fn diffs(data: Value) -> Result<Value, String> {
    let files = data
        .as_array()
        .ok_or("文件差异格式有误")?
        .iter()
        .map(|f| {
            let patch = f["diff"].as_str().unwrap_or("");
            let status = if f["deleted_file"] == true {
                "removed"
            } else if f["new_file"] == true {
                "added"
            } else if f["renamed_file"] == true {
                "renamed"
            } else {
                "modified"
            };
            json!({"filename":f["new_path"],"patch":patch,"status":status,
            "additions":patch.lines().filter(|s|s.starts_with('+')).count(),
            "deletions":patch.lines().filter(|s|s.starts_with('-')).count()})
        })
        .collect::<Vec<_>>();
    Ok(Value::Array(files))
}

fn rows(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn approvals(data: &Value, lab: bool) -> Vec<Value> {
    let mut result = Vec::new();
    let lists = if lab {
        vec![&data["approved_by"]]
    } else {
        vec![&data["assignees"], &data["api_reviewers"]]
    };
    for entry in lists.into_iter().flat_map(rows) {
        if !lab
            && entry["accept"] != true
            && entry["approved"] != true
            && entry["review_result"] != "approved"
        {
            continue;
        }
        let login = if lab {
            &entry["user"]["username"]
        } else {
            &entry["login"]
        };
        if login.is_string() {
            result.push(json!({"id":login,"user":{"login":login},"state":"APPROVED","body":""}));
        }
    }
    result
}

impl ForgeApi {
    pub(super) async fn other_overview(&self, branch: &str) -> Result<Value, String> {
        let lab = self.provider == Provider::Gitlab;
        let encoded = urlencoding::encode(branch);
        let path = if lab {
            format!("/merge_requests?state=opened&source_branch={encoded}&per_page=100")
        } else {
            format!("/pulls?state=open&head={encoded}&per_page=100")
        };
        let (repo, list) = tokio::try_join!(self.get(""), self.get(&path))?;
        let items = rows(&list)
            .iter()
            .filter(|r| {
                if lab {
                    r["source_project_id"] == r["target_project_id"]
                } else {
                    r["head"]["repo"]["id"].is_null() || r["head"]["repo"]["id"] == repo["id"]
                }
            })
            .map(|r| if lab { mr(r.clone()) } else { r.clone() })
            .collect::<Vec<_>>();
        Ok(json!({"base":repo["default_branch"],"items":items,"auth":self.auth}))
    }

    pub(super) async fn other_checks(&self, sha: &str) -> Value {
        let lab = self.provider == Provider::Gitlab;
        let path = if lab {
            format!("/repository/commits/{sha}/statuses?per_page=100")
        } else {
            format!("/commits/{sha}/check-runs?per_page=100")
        };
        let mut warnings = Vec::new();
        let result = self.get(&path).await.unwrap_or_else(|e| {
            warnings.push(e);
            Value::Null
        });
        let runs = if lab {
            rows(&result).iter().map(|job|json!({"name":job["name"],"status":job["status"],"html_url":job["target_url"]})).collect::<Vec<_>>()
        } else if result.is_array() {
            rows(&result).to_vec()
        } else {
            rows(&result["check_runs"]).to_vec()
        };
        json!({"checks":{"total_count":result["total_count"].as_u64().unwrap_or(runs.len() as u64),"check_runs":runs},"warnings":warnings,"auth":self.auth})
    }

    pub(super) async fn other_inspect(&self, n: u64, mut pr: Value) -> Result<Value, String> {
        let lab = self.provider == Provider::Gitlab;
        let notes = if lab {
            format!("/merge_requests/{n}/notes?sort=desc&order_by=created_at&per_page=100")
        } else {
            format!("/pulls/{n}/comments?per_page=100")
        };
        let approval_path = format!("/merge_requests/{n}/approvals");
        let (mut data, comments, approval) = tokio::join!(
            self.other_checks(pr["head"]["sha"].as_str().unwrap()),
            self.get(&notes),
            async {
                if lab {
                    self.get(&approval_path).await
                } else {
                    Ok(Value::Null)
                }
            }
        );
        let mut warnings = Vec::new();
        let comments = comments.unwrap_or_else(|e| {
            warnings.push(format!("评论 · {e}"));
            Value::Null
        });
        let approval = approval.unwrap_or_else(|e| {
            warnings.push(format!("批准状态 · {e}"));
            Value::Null
        });
        let mut notes = Vec::new();
        for v in rows(&comments) {
            if lab && v["system"] == true {
                continue;
            }
            let mut note = v.clone();
            if lab {
                note["user"] = json!({"login":v["author"]["username"]});
                note["path"] = v["position"]["new_path"].clone();
                note["line"] = v["position"]["new_line"].clone();
            }
            if v["body"]
                .as_str()
                .is_some_and(|s| s.starts_with("[要求修改]"))
            {
                note["state"] = json!("CHANGES_REQUESTED");
            } else {
                note["state"] = json!("COMMENTED");
            }
            notes.push(note);
        }
        if lab && pr["pipeline"]["sha"] == pr["head"]["sha"] && pr["pipeline"]["status"].is_string()
        {
            data["checks"]["check_runs"].as_array_mut().unwrap().insert(0,json!({"name":"Pipeline","status":pr["pipeline"]["status"],"html_url":pr["pipeline"]["web_url"]}));
        }
        if !lab && pr["state"] == "merged" {
            pr["merged"] = json!(true);
        }
        data["reviews"] = Value::Array(approvals(if lab { &approval } else { &pr }, lab));
        data["comments"] = Value::Array(notes);
        data["pr"] = pr;
        data["warnings"]
            .as_array_mut()
            .unwrap()
            .extend(warnings.into_iter().map(Value::String));
        Ok(data)
    }

    pub(super) async fn other_review(
        &self,
        n: u64,
        sha: &str,
        event: &str,
        body: &str,
    ) -> Result<Value, String> {
        let lab = self.provider == Provider::Gitlab;
        if event == "APPROVE" {
            if !body.trim().is_empty() {
                return Err("批准和评论请分开提交".into());
            }
            if lab {
                return self
                    .call(
                        &format!("/merge_requests/{n}/approve"),
                        Some(json!({"sha":sha})),
                    )
                    .await;
            }
            return self
                .call(&format!("/pulls/{n}/review"), Some(json!({"force":false})))
                .await;
        }
        let text = if event == "REQUEST_CHANGES" {
            format!("[要求修改] {body}")
        } else {
            body.to_owned()
        };
        let path = if lab {
            format!("/merge_requests/{n}/notes")
        } else {
            format!("/pulls/{n}/comments")
        };
        self.call(&path, Some(json!({"body":text}))).await
    }
}
