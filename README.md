# Casework

Casework is a command-line toolkit that helps large language models check the
software they write. A coding agent supplies a working example and a rule the
software must follow. Casework varies the input, runs the program, and gives
the agent a concrete example it can use to reproduce a failure and verify a fix.

## An example

Suppose a document importer accepts a project with an optional attachments
directory. Every example in the project includes that directory. The importer
passes the existing tests.

An agent can ask Casework to try the same document with an empty attachments
directory and with the directory missing. If the importer rejects the second
copy, the agent gets the exact change that triggered the failure. It can replay
that case after editing the importer and turn it into a regression test.

## Using Casework with a coding agent

Give the agent access to the `casework` executable alongside the project's
usual tools. The agent can use the project's own commands and fixtures, read
a short result, and request details when it needs them. Casework runs locally
and requires no model credentials.

The agent supplies the judgment about which changes are valid. For example,
an importer that **requires** an attachments directory should reject a project
without one. A useful check starts with a rule from the software's contract.

## License

[MIT](LICENSE)
