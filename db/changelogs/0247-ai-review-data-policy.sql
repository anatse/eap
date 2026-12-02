--liquibase formatted sql
--changeset enterprise-git-platform:0247-ai-review-data-policy
CREATE TABLE ai_review_data_policy (
    org_id UUID PRIMARY KEY REFERENCES organization(id) ON DELETE CASCADE,
    allowed_regions TEXT[] NOT NULL CHECK (cardinality(allowed_regions) > 0),
    updated_by TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE ai_review_allowed_provider (
    org_id UUID NOT NULL REFERENCES ai_review_data_policy(org_id) ON DELETE CASCADE,
    provider_id UUID NOT NULL REFERENCES catalog_entity(id),
    PRIMARY KEY (org_id, provider_id)
);

--rollback DROP TABLE ai_review_allowed_provider; DROP TABLE ai_review_data_policy;
