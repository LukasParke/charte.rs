package main

type Label string

type Owner struct {
	ID   string `json:"id"`
	Name string `json:"name,omitempty"`
}

type ProjectRequest struct {
	Name   string   `json:"name"`
	Labels []Label  `json:"labels,omitempty"`
	Owner  *Owner   `json:"owner"`
	Secret string   `json:"-"`
	private string
}

type ProjectResponse struct {
	ID    string `json:"id"`
	Owner Owner  `json:"owner"`
}
