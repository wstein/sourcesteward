//! Every source, bare remote and checkout is private to one fixture outside the workspace.
use crate::common::FixtureCommand as _;
use super::sync_flags::World;
use std::path::{Path,PathBuf};
use std::process::{Command,Output};

struct Fixture {
    w:World,
    local:PathBuf,
    old:String,
    tip:String,
}
impl Fixture {
    fn new()->Self{
        let w=World::new();
        assert!(!w.base.starts_with(env!("CARGO_MANIFEST_DIR")));
        let seed=w.p("seed");
        std::fs::create_dir(&seed).unwrap();
        w.git(&seed,&["init","-b","main"]);
        let old=w.commit(&seed,"file","before\n");
        w.git(&w.base,&["clone","-q","--bare","seed","origin.git"]);
        w.git(&w.base,&["clone","-q","origin.git","local"]);
        let local=w.p("local");
        let tip=w.commit(&seed,"file","after\n");
        w.git(&seed,&["push","-q",w.p("origin.git").to_str().unwrap(),"HEAD:main"]);
        Self{w,local,old,tip}
    }
    fn invoke(&self,dir:&Path,args:&[&str])->Output{
        Command::new(env!("CARGO_BIN_EXE_stw")).fixture_env_clear()
            .env("HOME",&self.w.home).env("PATH",std::env::var_os("PATH").unwrap())
            .env("GIT_CONFIG_NOSYSTEM","1").env("GIT_CEILING_DIRECTORIES",&self.w.base)
            .current_dir(dir).args(args).output().unwrap()
    }
    fn pull(&self,args:&[&str],ok:bool)->String{
        let out=self.invoke(&self.local,&[&["pull"][..],args].concat());
        assert_eq!(out.status.success(),ok,"{out:?}");
        let msg=format!("{}{}",String::from_utf8_lossy(&out.stdout),String::from_utf8_lossy(&out.stderr));
        assert!(msg.contains("pull"),"{msg}");
        msg
    }
    fn head(&self)->String{self.w.git(&self.local,&["rev-parse","HEAD"])}
}

#[test]
fn present_unedited_skip_worktree_file_gets_new_bytes_and_stays_skipped(){
    let f=Fixture::new();
    f.w.git(&f.local,&["update-index","--skip-worktree","file"]);
    f.pull(&[],true);
    assert_eq!(f.head(),f.tip);
    assert_eq!(std::fs::read_to_string(f.local.join("file")).unwrap(),"after\n");
    assert_eq!(f.w.git(&f.local,&["ls-files","-v","file"]),"S file");
}

#[test]
fn dry_run_sees_the_remote_without_writing_a_tracking_ref_or_index(){
    let f=Fixture::new();
    let index=std::fs::read(f.local.join(".git/index")).unwrap();
    let msg=f.pull(&["--dry-run"],true);
    assert!(msg.contains(&f.tip[..8]),"{msg}");
    assert_eq!(f.head(),f.old);
    assert_eq!(f.w.git(&f.local,&["rev-parse","origin/main"]),f.old);
    assert_eq!(std::fs::read(f.local.join(".git/index")).unwrap(),index);
    assert!(!f.local.join(".git/FETCH_HEAD").exists());
}

#[test]
fn a_diverged_branch_is_reported_without_rebase_or_reset(){
    let f=Fixture::new();
    let fork=f.w.commit(&f.local,"mine","local");
    assert!(f.pull(&[],false).contains("diverged"));
    assert_eq!(f.head(),fork);
    assert_eq!(f.w.git(&f.local,&["status","--porcelain"]),"");
}

#[test]
fn an_active_checkout_is_untouched_even_when_its_head_is_attached(){
    let f=Fixture::new();
    std::fs::write(f.local.join(".git/stw-task-binding"),"active").unwrap();
    let refs=f.w.git(&f.local,&["show-ref"]);
    assert!(f.pull(&[],false).contains("Task"));
    assert_eq!(f.w.git(&f.local,&["show-ref"]),refs);
    assert_eq!(f.head(),f.old);
    assert!(!f.local.join(".git/FETCH_HEAD").exists());
}

#[test]
fn dirty_hidden_content_is_not_overwritten(){
    let f=Fixture::new();
    f.w.git(&f.local,&["update-index","--skip-worktree","file"]);
    std::fs::write(f.local.join("file"),"mine").unwrap();
    assert!(f.pull(&[],false).contains("skip-worktree"));
    assert_eq!(f.head(),f.old);
    assert_eq!(std::fs::read_to_string(f.local.join("file")).unwrap(),"mine");
}

#[test]
fn current_repository_only_and_non_origin_upstream(){
    let f=Fixture::new();
    f.w.git(&f.local,&["remote","rename","origin","authority"]);
    f.w.git(&f.local,&["remote","add","origin","../missing.git"]);
    let subdir=f.local.join("subdir");
    std::fs::create_dir(&subdir).unwrap();
    let out=f.invoke(&subdir,&["pull"]);
    assert!(out.status.success(),"{out:?}");
    assert_eq!(f.head(),f.tip);
}

#[test]
fn recursive_visits_nested_pins_and_branches_after_a_parent_failure(){
    let f=Fixture::new();
    for child in ["branch","pin","missing"]{
        f.w.git(&f.local,&["submodule","add","-q","../origin.git",child]);
    }
    let branch=f.local.join("branch");
    let pin=f.local.join("pin");
    let nested=pin.join("nested");
    f.w.git(&branch,&["reset","--keep",&f.old]);
    f.w.git(&pin,&["submodule","add","-q","../origin.git","nested"]);
    f.w.commit(&pin,"root","submodule");
    f.w.git(&f.local,&["add","pin"]);
    f.w.commit(&f.local,"super","super");
    f.w.git(&pin,&["checkout","--detach","HEAD"]);
    f.w.git(&nested,&["checkout","--detach",&f.old]);
    f.w.git(&f.local,&["submodule","deinit","-f","missing"]);
    let index=f.w.git(&f.local,&["ls-files","--stage"]);
    let plan=f.pull(&["--recursive","--dry-run"],false);
    assert!(plan.contains("pin/nested") && plan.contains("branch") && plan.contains("missing"),"{plan}");
    for dir in [&branch,&nested] {
        assert_eq!(f.w.git(dir,&["rev-parse","HEAD"]),f.old);
    }
    let report=f.pull(&["--recursive"],false);
    assert!(report.contains("diverged") && report.contains("pin/nested") && report.contains("missing"),"{report}");
    for dir in [&branch,&nested] {
        assert_eq!(f.w.git(dir,&["rev-parse","HEAD"]),f.tip);
    }
    assert_eq!(f.w.git(&branch,&["symbolic-ref","--short","HEAD"]),"main");
    assert!(!f.local.join("missing/.git").exists());
    assert_eq!(f.w.git(&f.local,&["ls-files","--stage"]),index);
}
