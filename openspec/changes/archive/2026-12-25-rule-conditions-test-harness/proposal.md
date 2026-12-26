# Proposal: rule-conditions-test-harness

## Intent

Fix the `migrated_pool_without_conditions_migrations` test harness in
`backend/tests/rule_conditions_test.rs` so that
`test_migration_backfills_existing_rules` and
`test_migration_backfills_is_tor_rules_into_conditions` pass again.

The harness has two bugs that combine to break all tests that use it:

1. **Down migrations are applied.** `Migrator::new` loads every file matching
   `<VERSION>_<DESCRIPTION>.sql` in `migrations/` — including `.down.sql` files.
   `migrator.run()` filters them out via `migration_type.is_down_migration()`,
   but the manual loop in the harness does not, so it executes the `.down.sql`
   of `create_ip_lists` (`DROP TABLE ip_list_entries;`) against a fresh
   in-memory database and panics with `no such table: ip_list_entries`.

2. **The description check never matches.** sqlx replaces `_` with ` ` in
   migration descriptions (`create_rule_conditions` → `create rule
   conditions`), so `desc.contains("rule_conditions")` and
   `desc.contains("is_tor")` are always `false`. The two `rule_conditions`
   migrations are never captured into `create_sql` / `is_tor_sql`; the tests
   that need them fail at `unwrap_or_else`.

## Impact

- **Files changed:** `backend/tests/rule_conditions_test.rs` (harness only).
- **Production code untouched:** no changes to `src/`, migrations, or specs.
- **Test count:** the two tests currently failing start passing; the rest of
  the suite is unaffected.

## Approach

In `migrated_pool_without_conditions_migrations`:

1. Skip any migration with `migration.migration_type.is_down_migration()`.
2. Match the description with spaces (`"rule conditions"`, `"is tor"`) instead
   of underscores.

## Scope

- IN: the harness function and its doc comment.
- OUT: `create_migrated_pool` (already correct — it uses `migrator.run`),
  production code, the migration files themselves.
