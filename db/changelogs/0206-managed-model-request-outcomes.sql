--liquibase formatted sql

--changeset ai-author:0206-managed-model-request-outcomes splitStatements:false
ALTER TABLE deployment_token_usage_event
    ADD COLUMN request_outcome TEXT NOT NULL DEFAULT 'unknown',
    ADD CONSTRAINT deployment_token_usage_request_outcome
        CHECK (request_outcome IN ('success', 'transient_failure', 'permanent_failure', 'unknown'));

ALTER TABLE agent_run
    ADD COLUMN advisor_deployment_catalog_entity_id UUID REFERENCES catalog_entity(id),
    ADD COLUMN advisor_deployment_version INTEGER,
    ADD CONSTRAINT agent_run_advisor_deployment_pin_pair
        CHECK ((advisor_deployment_catalog_entity_id IS NULL) = (advisor_deployment_version IS NULL)),
    ADD CONSTRAINT agent_run_advisor_deployment_version_positive
        CHECK (advisor_deployment_version IS NULL OR advisor_deployment_version > 0);

CREATE FUNCTION pin_agent_run_advisor_deployment() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    run_org UUID;
    advisor_slug TEXT;
BEGIN
    IF NEW.profile_id IS NULL OR NEW.profile_version IS NULL THEN
        RETURN NEW;
    END IF;
    SELECT org_id INTO run_org FROM repository WHERE id = NEW.repo_id;
    SELECT profile_version.body->>'advisor_deployment' INTO advisor_slug
      FROM catalog_entity profile
      JOIN catalog_entity_version profile_version ON profile_version.entity_id = profile.id
     WHERE profile.org_id = run_org AND profile.kind = 'profile'
       AND profile.slug = NEW.profile_id AND profile_version.version = NEW.profile_version;
    IF advisor_slug IS NULL OR advisor_slug = '' THEN
        RETURN NEW;
    END IF;
    SELECT id, current_version
      INTO NEW.advisor_deployment_catalog_entity_id, NEW.advisor_deployment_version
      FROM catalog_entity
     WHERE org_id = run_org AND kind = 'deployment' AND slug = advisor_slug;
    IF NOT FOUND THEN
        NEW.advisor_deployment_catalog_entity_id := NULL;
        NEW.advisor_deployment_version := NULL;
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER agent_run_advisor_deployment_pin
BEFORE INSERT ON agent_run
FOR EACH ROW EXECUTE FUNCTION pin_agent_run_advisor_deployment();

--rollback DROP TRIGGER agent_run_advisor_deployment_pin ON agent_run;
--rollback DROP FUNCTION pin_agent_run_advisor_deployment();
--rollback ALTER TABLE agent_run DROP CONSTRAINT agent_run_advisor_deployment_version_positive, DROP CONSTRAINT agent_run_advisor_deployment_pin_pair, DROP COLUMN advisor_deployment_version, DROP COLUMN advisor_deployment_catalog_entity_id;
--rollback ALTER TABLE deployment_token_usage_event DROP CONSTRAINT deployment_token_usage_request_outcome, DROP COLUMN request_outcome;
