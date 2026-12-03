use super::*;

fn ours() -> Vec<String> {
    vec!["self-hosted".into(), "Linux".into(), "X64".into()]
}

fn one(text: &str) -> Job {
    let jobs = analyze(text, &ours()).unwrap();
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    jobs.into_iter().next().unwrap()
}

fn job(body: &str) -> Job {
    one(&format!("name: ci\non: push\njobs:\n  build:\n{body}"))
}

#[test]
fn a_label_and_a_list_can_be_replaced() {
    for written in [
        "ubuntu-latest",
        "'ubuntu-24.04'",
        "[self-hosted, other-ci]",
        "\n      - self-hosted\n      - other-ci",
    ] {
        let j = job(&format!(
            "    runs-on: {written}\n    steps:\n      - run: make\n"
        ));
        assert_eq!(j.status, Status::Replace, "{written}");
        assert_eq!((j.id.as_str(), j.line), ("build", 5));
        assert!(j.warnings.is_empty());
    }
}

#[test]
fn what_ruche_already_answers_to_is_left_alone() {
    for written in ["self-hosted", "[self-hosted, linux, x64]"] {
        assert_eq!(
            job(&format!("    runs-on: {written}\n")).status,
            Status::Served
        );
    }
}

#[test]
fn what_is_not_plain_or_cannot_run_here_is_left_to_the_person() {
    for body in [
        "    uses: org/repo/.github/workflows/x.yml@main\n",
        "    steps: []\n",
        "    runs-on: ${{ matrix.os }}\n",
        "    runs-on: [self-hosted, '${{ inputs.label }}']\n",
        "    runs-on:\n      group: big\n",
        "    runs-on: >-\n      ubuntu-latest\n",
        "    runs-on: windows-latest\n",
        "    runs-on: macos-14\n",
        "    runs-on: ubuntu-24.04-arm\n",
        "    runs-on: &where ubuntu-latest\n",
        "    runs-on: ubuntu-latest\n    container: node:22\n",
        "    runs-on: ubuntu-latest\n    services:\n      db:\n        image: postgres\n",
        "    runs-on: []\n",
    ] {
        assert!(matches!(job(body).status, Status::Manual(_)), "{body}");
    }
    let aliased = "jobs:\n  a:\n    runs-on: &w ubuntu-latest\n  b:\n    runs-on: *w\n";
    let jobs = analyze(aliased, &ours()).unwrap();
    assert!(
        jobs.iter().all(|j| matches!(j.status, Status::Manual(_))),
        "{jobs:?}"
    );
}

#[test]
fn steps_likely_to_fail_are_pointed_at() {
    let j = job(
        "    runs-on: ubuntu-latest\n    steps:\n      - run: sudo apt-get install -y x\n      - run: |\n          npx playwright install chromium --with-deps\n          docker build .\n      - uses: docker/build-push-action@v6\n",
    );
    assert_eq!(j.status, Status::Replace);
    assert_eq!(j.warnings.len(), 3, "{:?}", j.warnings);
    let quiet =
        job("    runs-on: ubuntu-latest\n    steps:\n      - run: echo pseudo-sudoku aptitude\n");
    assert!(quiet.warnings.is_empty(), "{:?}", quiet.warnings);
}

const FILE: &str = "# héader ☕\nname: ci\non: [push]\njobs:\n  a:\n    runs-on: ubuntu-latest # why\n    steps:\n      - run: |\n          echo \"runs-on: ubuntu-latest\"\n  b:\n    runs-on:\n      - self-hosted\n      - old-ci\n    needs: a\n  c:\n    runs-on: [self-hosted, \"old-ci\"]\n  d:\n    runs-on: ${{ matrix.os }}\n";

#[test]
fn only_the_chosen_runs_on_change_and_the_rest_is_kept_byte_for_byte() {
    let chosen = vec!["a".to_string(), "b".to_string()];
    let new = rewrite(FILE, &chosen, &ours()).unwrap();
    let list = "[self-hosted, Linux, X64]";
    let expected = FILE
        .replace(
            "runs-on: ubuntu-latest # why",
            &format!("runs-on: {list} # why"),
        )
        .replace(
            "runs-on:\n      - self-hosted\n      - old-ci\n",
            &format!("runs-on: {list}\n"),
        );
    assert_eq!(new, expected);
    // The third job, not chosen, then on its own; CRLF line ends are kept.
    let crlf = FILE.replace('\n', "\r\n");
    let new = rewrite(&crlf, &["c".to_string()], &ours()).unwrap();
    assert_eq!(new, crlf.replace("[self-hosted, \"old-ci\"]", list),);
}

#[test]
fn a_change_that_is_not_safe_is_refused_as_a_whole() {
    let labels = ours();
    for chosen in [vec!["a", "d"], vec!["nope"]] {
        let chosen: Vec<String> = chosen.into_iter().map(str::to_string).collect();
        assert!(rewrite(FILE, &chosen, &labels).is_err(), "{chosen:?}");
    }
    let commented =
        "jobs:\n  a:\n    runs-on:\n      - self-hosted\n      # the old one\n      - old-ci\n";
    assert!(rewrite(commented, &["a".to_string()], &labels).is_err());
    assert!(rewrite(FILE, &["a".to_string()], &[]).is_err());
}

#[test]
fn labels_are_quoted_when_yaml_would_read_them_otherwise() {
    let labels: Vec<String> = ["self-hosted", "true", "9", "a b", "x:\"y"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(
        yaml_list(&labels),
        "[self-hosted, \"true\", \"9\", \"a b\", \"x:\\\"y\"]"
    );
    let new = rewrite("jobs:\n  a:\n    runs-on: u\n", &["a".to_string()], &labels).unwrap();
    assert!(new.contains(&yaml_list(&labels)));
}

#[test]
fn files_that_cannot_be_read_say_so() {
    assert!(analyze("jobs: [", &ours()).is_err());
    assert!(analyze("a: 1\n---\nb: 2\n", &ours()).is_err());
    assert!(analyze("jobs: 3\n", &ours()).is_err());
    let deep = format!("jobs: {}{}\n", "[".repeat(200), "]".repeat(200));
    assert!(analyze(&deep, &ours()).is_err());
    assert!(analyze("name: nothing\n", &ours()).unwrap().is_empty());
}
