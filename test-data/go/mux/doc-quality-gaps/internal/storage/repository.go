package storage

import "charte.rs/muxdocqualitygaps/internal/model"

type Repository interface {
	TotalCount(tenantID string, options *model.QueryOptions) (model.TotalCount, error)
	Breakdown(tenantID string, options *model.QueryOptions) ([]model.EndpointBreakdown, error)
}
