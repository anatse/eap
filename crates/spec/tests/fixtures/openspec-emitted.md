# Release IDs

## Purpose
Publishing tagged releases with attached artifacts.

## Requirements

### Requirement: Release creation
<!-- id: REQ-REL-001 -->
The system SHALL allow a maintainer to create a release from an existing tag.

#### Scenario: Maintainer creates a release
- **WHEN** a maintainer creates a release for tag v1.0.0
- **THEN** the release is stored and listed for the repository

<!-- id: REQ-REL-002 -->

### Requirement: Artifact upload
The system SHALL allow uploading binary artifacts to an existing release.

#### Scenario: Maintainer uploads an artifact
- **WHEN** a maintainer uploads a file to release v1.0.0
- **THEN** the artifact is stored and downloadable

### Requirement: Release notes
<!-- id: REQ-REL-003 -->
The system SHALL store markdown release notes alongside a release.

#### Scenario: Maintainer writes notes
- **WHEN** a maintainer saves notes for release v1.0.0
- **THEN** the notes are rendered on the release page
