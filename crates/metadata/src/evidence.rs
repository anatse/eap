//! Evidence (evidence-graph, REQ-EVG-001): an immutable statement about a subject. The table and its immutability trigger are
//! `db/changelogs/0226-evidence.sql`; this module holds what reads and writes it.

#[cfg(test)]
mod tests {
    use common::RepoId;
    use uuid::Uuid;

    /// One row in a real repository of the shared ephemeral database, whose schema `test_support` builds from the migration files.
    async fn seeded(pool: &sqlx::PgPool) -> (RepoId, Uuid) {
        let repo = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, '/tmp/unused')").bind(repo.as_uuid()).bind(format!("evidence-{repo}")).execute(pool).await.unwrap();
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO evidence (digest, repo_id, subject_kind, subject_ref, predicate_type, predicate, produced_by_kind, produced_by_id) \
             VALUES ($1, $2, 'commit', $3, 'check.completed', '{\"context\":\"ci/test\",\"conclusion\":\"success\"}'::jsonb, 'external_system', 'jenkins') RETURNING id",
        )
        .bind("a".repeat(64))
        .bind(repo.as_uuid())
        .bind("b".repeat(40))
        .fetch_one(pool)
        .await
        .unwrap();
        (repo, id)
    }

    async fn insert(pool: &sqlx::PgPool, repo: RepoId, digest: &str, kind: &str, predicate: &str) -> Result<sqlx::postgres::PgQueryResult, sqlx::Error> {
        sqlx::query(
            "INSERT INTO evidence (digest, repo_id, subject_kind, subject_ref, predicate_type, predicate, produced_by_kind, produced_by_id) \
             VALUES ($1, $2, $3, 'x', 'check.completed', $4::jsonb, 'execution', 'run')",
        )
        .bind(digest)
        .bind(repo.as_uuid())
        .bind(kind)
        .bind(predicate)
        .execute(pool)
        .await
    }

    #[tokio::test]
    async fn an_evidence_row_cannot_be_updated_or_deleted() {
        let pool = test_support::ephemeral_db_pool().await;
        let (_repo, id) = seeded(&pool).await;
        for statement in [
            "UPDATE evidence SET predicate = '{\"context\":\"ci/test\",\"conclusion\":\"failure\"}'::jsonb WHERE id = $1",
            "UPDATE evidence SET digest = repeat('c', 64) WHERE id = $1",
            "UPDATE evidence SET signature = '\\x00'::bytea WHERE id = $1",
            "DELETE FROM evidence WHERE id = $1",
        ] {
            let error = sqlx::query(statement).bind(id).execute(&pool).await.expect_err(&format!("the database accepted: {statement}"));
            assert!(error.to_string().contains("evidence is immutable"), "{statement}: {error}");
        }
        let (predicate, digest): (serde_json::Value, String) = sqlx::query_as("SELECT predicate, digest FROM evidence WHERE id = $1").bind(id).fetch_one(&pool).await.unwrap();
        assert_eq!(predicate["conclusion"], "success", "a refused statement changed nothing");
        assert_eq!(digest, "a".repeat(64));
    }

    /// The trigger refuses every delete of a row, and the deletion of a repository deletes its evidence: the two must hold together.
    #[tokio::test]
    async fn deleting_a_repository_takes_its_evidence_with_it() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo, id) = seeded(&pool).await;
        let (other_repo, other_id) = seeded(&pool).await;
        sqlx::query("DELETE FROM repository WHERE id = $1").bind(repo.as_uuid()).execute(&pool).await.expect("a repository with evidence can be deleted");
        let left: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM evidence WHERE id = ANY($1)").bind(vec![id, other_id]).fetch_all(&pool).await.unwrap();
        assert_eq!(left, vec![other_id], "only the evidence of the deleted repository is gone");
        sqlx::query("DELETE FROM repository WHERE id = $1").bind(other_repo.as_uuid()).execute(&pool).await.unwrap();
    }

    #[tokio::test]
    async fn a_row_of_the_wrong_shape_is_refused_and_the_signature_may_be_empty() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo, id) = seeded(&pool).await;
        let signature: Option<Vec<u8>> = sqlx::query_scalar("SELECT signature FROM evidence WHERE id = $1").bind(id).fetch_one(&pool).await.unwrap();
        assert_eq!(signature, None, "nothing writes the signature (EVG-D5)");
        let good = "d".repeat(64);
        assert!(insert(&pool, repo, &good, "commit", "{}").await.is_ok());
        assert!(insert(&pool, repo, "not-a-digest", "commit", "{}").await.is_err(), "a digest is 64 lowercase hex characters");
        assert!(insert(&pool, repo, &good, "branch", "{}").await.is_err(), "the subject kinds are a closed list");
        assert!(insert(&pool, repo, &good, "commit", "[1]").await.is_err(), "a body is a JSON object");
        sqlx::query("DELETE FROM repository WHERE id = $1").bind(repo.as_uuid()).execute(&pool).await.unwrap();
    }
}
