# Security policy

## Supported versions

Fixes go into the latest release only. If you run an older version, update to the latest one first and check whether the problem is still there.

## Report a vulnerability

Please don't open a public issue for a vulnerability. Report it in private through GitHub: open the [**Security** tab](https://github.com/sfeSantos/mockiapi/security) of the repository and choose **Report a vulnerability**.

It helps to include:

- the version, and how you run it (binary, Docker or from source)
- the steps or the requests that reproduce the problem
- what an attacker gains from it

This project is maintained by one person, so an answer can take a few days. Once the problem is confirmed, the fix and the date to make it public are agreed with you in the report. You are credited in the advisory unless you prefer not to be.

## What mockiapi protects, and what it does not

mockiapi is a development tool. It has no login, and it listens on every network interface. Anyone who can reach its port can use the dashboard, change the mocks and read the request log. That is known and is not a vulnerability by itself: keep the port on a network you trust, and don't send real credentials or real data to a mock.

These are vulnerabilities, and reports about them are welcome:

- a website you visit that can change your mocks or read data from the dashboard's API
- a request that reads or writes files outside the data directory
- a request that runs code on the machine, or brings the server down
- credentials that show up in the logs where the README says they are redacted
