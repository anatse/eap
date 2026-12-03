# Session Authentication

## Purpose

Reject expired sessions consistently at the platform boundary.

## Requirements

### Requirement: Expired sessions are rejected
<!-- id: REQ-AUTH-001 -->
The system SHALL reject a session when its expiration time is earlier than the current time.

#### Scenario: An expired session is presented
- **WHEN** a request carries a session whose expiration time is in the past
- **THEN** authentication fails with an expired-session result

#### Scenario: A current session is presented
- **WHEN** a request carries a session whose expiration time is in the future
- **THEN** authentication continues to the protected resource
