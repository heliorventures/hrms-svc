CREATE TABLE department (
 id uuid PRIMARY KEY, tenant_id uuid NOT NULL, parent_department_id uuid REFERENCES department(id),
 name varchar(255) NOT NULL, code varchar(50) NOT NULL, head_employee_id uuid,
 is_deleted boolean NOT NULL DEFAULT false, deleted_at timestamptz, deleted_by uuid,
 created_at timestamptz NOT NULL DEFAULT now(), updated_at timestamptz NOT NULL DEFAULT now(),
 CONSTRAINT uq_department_tenant_code UNIQUE(tenant_id,code)
);
CREATE TABLE "user" (id uuid PRIMARY KEY, tenant_id uuid NOT NULL);
CREATE TABLE private_source_cutover(tenant_id uuid PRIMARY KEY,producer_generation bigint NOT NULL);
CREATE TABLE company_event_outbox(
 id uuid PRIMARY KEY,source_tenant_id uuid NOT NULL,organization_id uuid,event_type text,
 aggregate_type text,aggregate_id uuid,aggregate_version bigint,event_envelope jsonb NOT NULL,
 event_stream text,created_at timestamptz
);
