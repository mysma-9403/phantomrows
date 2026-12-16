/*-------------------------------------------------------------------------
 *
 * phantomrows.c
 *		Make the planner trust pg_class.relpages/reltuples instead of the
 *		physical size of the relation on disk.
 *
 * PostgreSQL's planner does not take the row count straight from the
 * catalog.  estimate_rel_size() asks the storage manager how many 8 kB
 * pages the relation actually occupies and then scales reltuples by the
 * ratio between that number and pg_class.relpages.  The scaling keeps
 * estimates sane on a table that has grown since the last ANALYZE, but it
 * also means that a table with zero pages on disk is estimated at zero
 * rows no matter what pg_restore_relation_stats() wrote into the catalog.
 *
 * Restoring production statistics into an empty database is therefore only
 * half of the job.  This module installs a get_relation_info_hook that runs
 * after the core code has read the physical sizes and puts the catalog
 * values back, for the relation and for each of its indexes.
 *
 * Disable it per session with SET phantomrows.enabled = off; that is how
 * the benchmark attributes a plan change to this hook rather than to the
 * injected statistics.
 *
 * Copyright (c) 2026, phantomrows contributors
 * Licensed under the PostgreSQL License.
 *
 *-------------------------------------------------------------------------
 */
#include "postgres.h"

#include "access/htup_details.h"
#include "catalog/pg_class.h"
#include "fmgr.h"
#include "nodes/pathnodes.h"
#include "optimizer/plancat.h"
#include "utils/guc.h"
#include "utils/syscache.h"

PG_MODULE_MAGIC;

void		_PG_init(void);

static get_relation_info_hook_type prev_get_relation_info_hook = NULL;

static bool phantomrows_enabled = true;

/*
 * Read relpages/reltuples/relallvisible straight from pg_class.
 *
 * Returns false when the relation is gone, has never been analyzed
 * (reltuples < 0) or has no statistics worth restoring (relpages == 0).
 * In all of those cases the core estimate is left alone, which is what we
 * want: the module must be a no-op on a database that was never injected.
 */
static bool
phantomrows_catalog_size(Oid relid, BlockNumber *pages, double *tuples,
						 BlockNumber *allvisible)
{
	HeapTuple	tp;
	Form_pg_class reltup;

	tp = SearchSysCache1(RELOID, ObjectIdGetDatum(relid));
	if (!HeapTupleIsValid(tp))
		return false;

	reltup = (Form_pg_class) GETSTRUCT(tp);

	if (reltup->relpages <= 0 || reltup->reltuples < 0)
	{
		ReleaseSysCache(tp);
		return false;
	}

	*pages = (BlockNumber) reltup->relpages;
	*tuples = (double) reltup->reltuples;
	*allvisible = (BlockNumber) reltup->relallvisible;

	ReleaseSysCache(tp);
	return true;
}

static void
phantomrows_get_relation_info(PlannerInfo *root, Oid relationObjectId,
							  bool inhparent, RelOptInfo *rel)
{
	BlockNumber pages;
	double		tuples;
	BlockNumber allvisible;
	ListCell   *lc;

	/* Play nice with anything else that wants this hook (HypoPG, ...). */
	if (prev_get_relation_info_hook)
		prev_get_relation_info_hook(root, relationObjectId, inhparent, rel);

	if (!phantomrows_enabled)
		return;

	if (phantomrows_catalog_size(relationObjectId, &pages, &tuples, &allvisible))
	{
		rel->pages = pages;
		rel->tuples = tuples;
		rel->allvisfrac = Min(1.0, (double) allvisible / (double) pages);
	}

	/*
	 * Index sizes go through estimate_rel_size() as well, so an empty index
	 * looks free to scan and the planner picks it for everything.  Restore
	 * those too, or the shadow plan is index-happy in a way production is
	 * not.
	 */
	foreach(lc, rel->indexlist)
	{
		IndexOptInfo *info = (IndexOptInfo *) lfirst(lc);

		if (phantomrows_catalog_size(info->indexoid, &pages, &tuples, &allvisible))
		{
			info->pages = pages;
			info->tuples = tuples;
		}
	}
}

void
_PG_init(void)
{
	DefineCustomBoolVariable("phantomrows.enabled",
							 "Trust pg_class sizes instead of the relation's physical size.",
							 "Turn this off to compare a shadow plan against the "
							 "same database without the hook.",
							 &phantomrows_enabled,
							 true,
							 PGC_USERSET,
							 0,
							 NULL, NULL, NULL);

	MarkGUCPrefixReserved("phantomrows");

	prev_get_relation_info_hook = get_relation_info_hook;
	get_relation_info_hook = phantomrows_get_relation_info;
}
