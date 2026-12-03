use serde_json::json;

use super::*;

#[test]
fn gateway_failures_are_transient_and_other_errors_are_not() {
    for status in [502, 503, 504] {
        assert!(is_transient_status(status), "{status}");
    }
    for status in [400, 401, 403, 404, 409, 500] {
        assert!(!is_transient_status(status), "{status}");
    }
}

#[test]
fn no_row_means_no_access() {
    assert_eq!(
        parse_join_outcome(&json!([])).unwrap(),
        JoinOutcome::NoAccess
    );
}

#[test]
fn a_member_joins_with_their_role() {
    let rows = json!([{
        "session_id": "s",
        "owner_id": "owner",
        "role": "reader",
        "is_owner": false,
        "has_ended": false,
    }]);
    assert_eq!(
        parse_join_outcome(&rows).unwrap(),
        JoinOutcome::Joined(Membership {
            owner_id: "owner".to_owned(),
            role: Role::Reader,
            is_owner: false,
        })
    );
}

#[test]
fn an_ended_session_is_reported_as_such_to_its_participants() {
    for is_owner in [false, true] {
        let rows = json!([{
            "session_id": "s",
            "owner_id": "owner",
            "role": "executor",
            "is_owner": is_owner,
            "has_ended": true,
        }]);
        assert_eq!(parse_join_outcome(&rows).unwrap(), JoinOutcome::Ended);
    }
}

#[test]
fn an_unknown_role_grants_nothing() {
    let rows = json!([{
        "session_id": "s",
        "owner_id": "owner",
        "role": "admin",
        "is_owner": false,
        "has_ended": false,
    }]);
    assert_eq!(parse_join_outcome(&rows).unwrap(), JoinOutcome::NoAccess);
}

#[test]
fn quotes_values_of_in_lists() {
    assert_eq!(super::postgrest_quoted("host:mac"), "\"host:mac\"");
    assert_eq!(
        super::postgrest_quoted(r#"host:a"b\c"#),
        r#""host:a\"b\\c""#
    );
    assert_eq!(
        super::percent_encode("\"host:my mac\",\"device:1\""),
        "%22host:my%20mac%22,%22device:1%22"
    );
}
