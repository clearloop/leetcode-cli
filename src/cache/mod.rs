//! Save bad network\'s ass.
pub mod models;
pub mod parser;
pub mod schemas;
mod sql;
use self::models::*;
use self::schemas::{problems::dsl::*, tags::dsl::*};
use self::sql::*;
use crate::helper::test_cases_path;
use crate::{err::Error, plugins::LeetCode};
use anyhow::anyhow;
use colored::Colorize;
use diesel::prelude::*;
use reqwest::Response;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::{collections::HashMap, time::Duration};

/// Delay before the first verdict request, doubled after each one
const VERIFY_DELAY: Duration = Duration::from_millis(500);
/// Longest delay between two verdict requests
const VERIFY_MAX_DELAY: Duration = Duration::from_secs(4);
/// Time allowed for a verdict
const VERIFY_TIMEOUT: Duration = Duration::from_secs(120);

/// sqlite connection
pub fn conn(p: String) -> SqliteConnection {
    SqliteConnection::establish(&p).unwrap_or_else(|_| panic!("Error connecting to {:?}", p))
}

/// Condition submit or test
#[derive(Clone, Debug, Default)]
pub enum Run {
    Test,
    #[default]
    Submit,
}

/// Requests if data not download
#[derive(Clone)]
pub struct Cache(pub LeetCode);

impl Cache {
    /// Connect to the cache, creating the file and its tables when missing
    fn conn(&self) -> Result<SqliteConnection, Error> {
        let mut c = conn(self.0.conf.storage.cache()?);
        diesel::sql_query(CREATE_PROBLEMS_IF_NOT_EXISTS).execute(&mut c)?;
        diesel::sql_query(CREATE_TAGS_IF_NOT_EXISTS).execute(&mut c)?;
        Ok(c)
    }

    /// Clean cache
    pub fn clean(&self) -> Result<(), Error> {
        Ok(std::fs::remove_file(self.0.conf.storage.cache()?)?)
    }

    /// ref to download problems
    pub async fn update(self) -> Result<(), Error> {
        self.download_problems().await?;
        Ok(())
    }

    pub fn update_after_ac(self, rid: i32) -> Result<(), Error> {
        let mut c = self.conn()?;
        let target = problems.filter(id.eq(rid));
        diesel::update(target)
            .set(status.eq("ac"))
            .execute(&mut c)?;
        Ok(())
    }

    async fn get_user_info(&self) -> Result<(String, bool), Error> {
        let user = parser::user(self.clone().0.get_user_info().await?.json().await?);
        match user {
            None => Err(Error::NoneError),
            Some(None) => Err(Error::CookieError),
            Some(Some((s, b))) => Ok((s, b)),
        }
    }

    async fn is_session_bad(&self) -> bool {
        // i.e. self.get_user_info().contains_err(Error::CookieError)
        matches!(self.get_user_info().await, Err(Error::CookieError))
    }

    async fn resp_to_json<T: DeserializeOwned>(&self, resp: Response) -> Result<T, Error> {
        let maybe_json: Result<T, _> = resp.json().await;
        if maybe_json.is_err() && self.is_session_bad().await {
            Err(Error::CookieError)
        } else {
            Ok(maybe_json?)
        }
    }

    /// Download leetcode problems to db
    pub async fn download_problems(self) -> Result<Vec<Problem>, Error> {
        info!("Fetching leetcode problems...");
        let mut ps: Vec<Problem> = vec![];

        for i in &self.0.conf.sys.categories.to_owned() {
            let json = self
                .0
                .clone()
                .get_category_problems(i)
                .await?
                .json() // does not require LEETCODE_SESSION
                .await?;
            parser::problem(&mut ps, json).ok_or(Error::NoneError)?;
        }

        // `desc` is absent from the update: the list API does not return it, and
        // the row may hold one that `get_question` has already downloaded.
        self.conn()?.transaction::<_, Error, _>(|c| {
            for p in &ps {
                diesel::insert_into(problems)
                    .values(p)
                    .on_conflict(id)
                    .do_update()
                    .set((
                        category.eq(&p.category),
                        fid.eq(p.fid),
                        level.eq(p.level),
                        locked.eq(p.locked),
                        name.eq(&p.name),
                        percent.eq(p.percent),
                        slug.eq(&p.slug),
                        starred.eq(p.starred),
                        status.eq(&p.status),
                    ))
                    .execute(c)?;
            }
            Ok(())
        })?;

        Ok(ps)
    }

    /// Get problem
    pub fn get_problem(&self, rfid: i32) -> Result<Problem, Error> {
        let p: Problem = problems.filter(fid.eq(rfid)).first(&mut self.conn()?)?;
        if p.category != "algorithms" {
            return Err(anyhow!("No support for database and shell questions yet").into());
        }

        Ok(p)
    }

    /// Get problem from name
    pub fn get_problem_id_from_name(&self, problem_name: &String) -> Result<i32, Error> {
        let p: Problem = problems
            .filter(name.eq(problem_name))
            .first(&mut self.conn()?)?;
        if p.category != "algorithms" {
            return Err(anyhow!("No support for database and shell questions yet").into());
        }
        Ok(p.fid)
    }

    /// Get daily problem
    pub async fn get_daily_problem_id(&self) -> Result<i32, Error> {
        parser::daily(
            self.clone()
                .0
                .get_question_daily()
                .await?
                .json() // does not require LEETCODE_SESSION
                .await?,
        )
        .ok_or(Error::NoneError)
    }

    /// Get problems from cache
    pub fn get_problems(&self) -> Result<Vec<Problem>, Error> {
        Ok(problems.load::<Problem>(&mut self.conn()?)?)
    }

    /// Get question
    #[allow(clippy::useless_let_if_seq)]
    pub async fn get_question(&self, rfid: i32) -> Result<Question, Error> {
        let target: Problem = problems.filter(fid.eq(rfid)).first(&mut self.conn()?)?;

        let ids = match target.level {
            1 => target.fid.to_string().green(),
            2 => target.fid.to_string().yellow(),
            3 => target.fid.to_string().red(),
            _ => target.fid.to_string().dimmed(),
        };

        println!(
            "\n[{}] {} {}\n\n",
            ids,
            target.name.bold().underline(),
            "is on the run...".dimmed()
        );

        if target.category != "algorithms" {
            return Err(anyhow!("No support for database and shell questions yet").into());
        }

        let mut rdesc = Question::default();
        if !target.desc.is_empty() {
            rdesc = serde_json::from_str(&target.desc)?;
        } else {
            let json: Value = self
                .0
                .clone()
                .get_question_detail(&target.slug)
                .await?
                .json()
                .await?;
            debug!("{:#?}", json);
            match parser::desc(&mut rdesc, json) {
                None => return Err(Error::NoneError),
                Some(false) => {
                    return if self.is_session_bad().await {
                        Err(Error::CookieError)
                    } else {
                        Err(Error::PremiumError)
                    };
                }
                Some(true) => (),
            }

            // update the question
            let sdesc = serde_json::to_string(&rdesc)?;
            diesel::update(&target)
                .set(desc.eq(sdesc))
                .execute(&mut self.conn()?)?;
        }

        Ok(rdesc)
    }

    pub async fn get_tagged_questions(self, rslug: &str) -> Result<Vec<String>, Error> {
        trace!("Geting {} questions...", rslug);
        let cached = tags
            .filter(tag.eq(rslug))
            .first::<Tag>(&mut self.conn()?)
            .optional()?;
        if let Some(t) = cached {
            let ids: Vec<String> = serde_json::from_str(&t.refs)?;
            if !ids.is_empty() {
                trace!("Got {} questions from local cache...", rslug);
                return Ok(ids);
            }
        }

        let ids = parser::tags(
            self.clone()
                .0
                .get_question_ids_by_tag(rslug)
                .await?
                .json()
                .await?,
        )
        .ok_or(Error::NoneError)?;

        // LeetCode answers an unknown tag with an empty list.
        if !ids.is_empty() {
            let t = Tag {
                r#tag: rslug.to_string(),
                r#refs: serde_json::to_string(&ids)?,
            };
            let mut c = self.conn()?;
            diesel::delete(tags.filter(tag.eq(rslug))).execute(&mut c)?;
            diesel::insert_into(tags).values(&t).execute(&mut c)?;
        }

        Ok(ids)
    }

    pub fn get_tags(&self) -> Result<Vec<Tag>, Error> {
        Ok(tags.load::<Tag>(&mut self.conn()?)?)
    }

    /// run_code data
    async fn pre_run_code(
        &self,
        run: Run,
        rfid: i32,
        test_case: Option<String>,
    ) -> Result<(HashMap<&'static str, String>, [String; 2]), Error> {
        trace!("pre-run code...");
        use crate::helper::code_path;
        use std::fs::File;
        use std::io::Read;

        let mut p = self.get_problem(rfid)?;
        if p.desc.is_empty() {
            trace!("Problem description does not exist, pull desc and exec again...");
            self.get_question(rfid).await?;
            p = self.get_problem(rfid)?;
        }

        let d: Question = serde_json::from_str(&p.desc)?;
        let conf = &self.0.conf;
        let mut json: HashMap<&'static str, String> = HashMap::new();
        let mut code: String = "".to_string();

        let maybe_file_testcases: Option<String> = test_cases_path(&p)
            .map(|file_name| {
                let mut tests = "".to_string();
                File::open(file_name)
                    .and_then(|mut file_descriptor| file_descriptor.read_to_string(&mut tests))
                    .map(|_| Some(tests))
                    .unwrap_or(None)
            })
            .unwrap_or(None);

        let maybe_all_testcases: Option<String> = if d.all_cases.is_empty() {
            None
        } else {
            Some(d.all_cases.to_string())
        };

        // Takes test cases using following priority
        // 1. cli parameter
        // 2. if test cases file exist, use the file test cases(user can edit it)
        // 3. test cases from problem desc all test cases
        // 4. sample test case from the task
        let test_case = test_case
            .or(maybe_file_testcases)
            .or(maybe_all_testcases)
            .unwrap_or(d.case);

        File::open(code_path(&p, None)?)?.read_to_string(&mut code)?;

        let code = if conf.code.edit_code_marker {
            let begin = code.find(&conf.code.start_marker);
            let end = code.find(&conf.code.end_marker);
            if let (Some(l), Some(r)) = (begin, end) {
                code.get((l + conf.code.start_marker.len())..r)
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| code)
            } else {
                code
            }
        } else {
            code
        };

        json.insert("lang", conf.code.lang.to_string());
        json.insert("question_id", p.id.to_string());
        json.insert("typed_code", code);

        // pass manually data
        json.insert("name", p.name.to_string());
        json.insert("data_input", test_case);

        let url = match run {
            Run::Test => conf.sys.urls.test(&p.slug),
            Run::Submit => {
                json.insert("judge_type", "large".to_string());
                conf.sys.urls.submit(&p.slug)
            }
        };

        Ok((json, [url, conf.sys.urls.problem(&p.slug)]))
    }

    /// Poll the judge until it has a verdict for `rid`
    async fn recur_verify(&self, rid: &str) -> Result<VerifyResult, Error> {
        trace!("Run verify recursion...");
        let mut delay = VERIFY_DELAY;
        loop {
            tokio::time::sleep(delay).await;
            let res: VerifyResult = self
                .resp_to_json(self.clone().0.verify_result(rid.to_string()).await?)
                .await?;
            if res.state == "SUCCESS" {
                return Ok(res);
            }
            delay = (delay * 2).min(VERIFY_MAX_DELAY);
        }
    }

    /// Exec problem filter —— Test or Submit
    pub async fn exec_problem(
        &self,
        rfid: i32,
        run: Run,
        test_case: Option<String>,
    ) -> Result<VerifyResult, Error> {
        trace!("Exec problem filter —— Test or Submit");
        let (json, [url, refer]) = self.pre_run_code(run.clone(), rfid, test_case).await?;
        trace!("Pre-run code result {:#?}, {}, {}", json, url, refer);

        let text = self
            .0
            .clone()
            .run_code(json.clone(), url.clone(), refer.clone())
            .await?
            .text()
            .await?;

        let run_res: RunCode = serde_json::from_str(&text).map_err(|e| {
            anyhow!(
                "Failed to decode run code result, could be caused by cookie expiration, \
                 csrf token mismatch, or network issue:\n {e}, raw response:\n {text}\n, \
                 please report this issue at https://github.com/clearloop/leetcode-cli/issues/new"
            )
        })?;

        trace!("Run code result {:#?}", run_res);

        // Check if leetcode accepted the Run request
        if match run {
            Run::Test => run_res.interpret_id.is_empty(),
            Run::Submit => run_res.submission_id == 0,
        } {
            return Err(Error::CookieError);
        }

        let rid = match run {
            Run::Test => run_res.interpret_id,
            Run::Submit => run_res.submission_id.to_string(),
        };
        let mut res = tokio::time::timeout(VERIFY_TIMEOUT, self.recur_verify(&rid))
            .await
            .map_err(|_| {
                anyhow!(
                    "LeetCode returned no verdict within {} seconds, \
                     the code was sent and may still be judged: {refer}",
                    VERIFY_TIMEOUT.as_secs()
                )
            })??;
        trace!("Recur verify result {:#?}", res);

        res.name = json.get("name").ok_or(Error::NoneError)?.to_string();
        res.data_input = json.get("data_input").ok_or(Error::NoneError)?.to_string();
        res.result_type = run;
        Ok(res)
    }

    /// New cache
    pub fn new() -> Result<Self, Error> {
        let cache = Cache(LeetCode::new()?);
        cache.conn()?;

        Ok(cache)
    }
}
