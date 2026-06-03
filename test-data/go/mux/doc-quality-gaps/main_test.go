package main

import (
	"testing"

	"example.com/cheart/muxdocqualitygaps/internal/model"
)

type WebHandlerTestCase struct {
	Name           string
	ExpectedCode   int
	ExpectedTenant string
}

type RepositoryTestCase struct {
	Name    string
	Options model.QueryOptions
}

type MockRepository struct {
	Recorder *MockRepositoryMockRecorder
}

type MockRepositoryMockRecorder struct {
	Calls []string
}

func TestFixtureCompiles(t *testing.T) {
	t.Helper()
}
