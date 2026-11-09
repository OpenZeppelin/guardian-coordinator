DROP TABLE operator_actions;
DROP TABLE operator_sessions;
DROP TABLE operator_challenges;
DROP INDEX accounts_by_creation;
ALTER TABLE accounts DROP COLUMN paused_by;
