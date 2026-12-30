DO $$
BEGIN
    IF to_regprocedure('audit.adopt_chain_tables()') IS NULL THEN
        RAISE EXCEPTION 'run infra/postgres/init/02-roles.sh (just roles) as the database superuser before migrating';
    END IF;
END
$$;

SELECT audit.adopt_chain_tables();
