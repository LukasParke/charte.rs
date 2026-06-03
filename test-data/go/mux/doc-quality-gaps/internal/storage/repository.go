package storage

import "example.com/cheart/muxdocqualitygaps/internal/model"

type Repository interface {
	TotalCount(tenantID string, options *model.QueryOptions) (model.TotalCount, error)
	Breakdown(tenantID string, options *model.QueryOptions) ([]model.EndpointBreakdown, error)
}
