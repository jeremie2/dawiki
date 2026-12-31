"""Actual directory, policy and audit SQL for individual/bulk trust."""
from admin_activity_sql import constant, directory, COUNT, MIGRATIONS
from metadata_migrations import apply, assert_integrity, database, legacy_fixture, must_reject

NAME = "20261231160000_create_admin_trust_log.sql"
UPDATE = constant("UPDATE_TRUST_SQL")
INSERT = constant("INSERT_TRUST_LOG_SQL")
RELEASE = constant("RELEASE_EXCLUDED_LOCKS_SQL")
TARGET = constant("TARGET_TRUST_SQL")
LOG = constant("LOG_SQL")
LOG_COUNT = constant("LOG_COUNT_SQL")


def main():
    with database() as db:
        apply(db, [p for p in MIGRATIONS if p.name < NAME])
        legacy_fixture(db)
        db.execute("""INSERT INTO users(id,nickname,email,role,moderation_state,suspended_until)
            VALUES(2,'staff','staff@example.invalid','staff','active',NULL),
                  (3,'admin','admin@example.invalid','admin','active',NULL),
                  (4,'blocked','blocked@example.invalid','user','blocked',NULL),
                  (5,'suspended','suspended@example.invalid','user','suspended','2099-01-01 00:00:00'),
                  (6,'expired','expired@example.invalid','user','suspended','2000-01-01 00:00:00'),
                  (7,'otheradmin','other@example.invalid','admin','active',NULL)""")
        db.execute("INSERT INTO admin_role_changes(actor_id,target_id,old_role,new_role) VALUES(3,2,'user','staff')")
        db.execute("""INSERT INTO admin_moderation_changes(actor_id,target_id,old_state,new_state)
            VALUES(3,4,'active','blocked')""")
        db.commit()
        tables = ("users", "user_sessions", "page_edit_locks", "admin_role_changes", "admin_moderation_changes")
        before = {t: db.execute(f"SELECT * FROM {t} ORDER BY 1").fetchall() for t in tables}
        apply(db, [p for p in MIGRATIONS if p.name == NAME])
        assert before == {t: db.execute(f"SELECT * FROM {t} ORDER BY 1").fetchall() for t in tables}
        apply(db, [p for p in MIGRATIONS if p.name > NAME])
        assert db.execute(LOG_COUNT).fetchone() == (2,)
        print("PASS: additive trust audit migration preserves account state and previous logs")

        def state(id):
            return db.execute(TARGET, (id,)).fetchone()

        def policy(id):
            return db.execute("SELECT effective_state,can_login,can_contribute FROM user_moderation_policy WHERE user_id=?", (id,)).fetchone()

        def change(id, new, version, old, reason=None):
            assert db.execute(UPDATE, (new,id,version,3)).rowcount == 1
            db.execute(INSERT, (3,id,old,new,reason))
            if not new:
                db.execute(RELEASE, (id,))

        def names(**kwargs):
            return [r[6] for r in directory(db, **kwargs)]

        assert set(names(status="active")) == {1,2,3,6,7}
        assert names(status="blocked") == [4]
        assert names(status="suspended") == [5]
        for target, version, new in [(3,0,1),(7,0,1),(1,9,1),(1,0,0),(1,0,2)]:
            assert db.execute(UPDATE, (new,target,version,3)).rowcount == 0
        db.rollback()
        for row in [(3,3,0,1,None),(3,1,1,1,None),(3,1,2,1,None),(999,1,0,1,None),(3,1,0,1,"x"*251)]:
            must_reject(db, INSERT,row)
        db.commit()
        # A later failure must roll back an earlier target and its log.
        db.execute("BEGIN IMMEDIATE")
        change(1,1,0,0)
        assert db.execute(UPDATE,(1,2,99,3)).rowcount == 0
        db.rollback()
        assert state(1) == ("user",0,0)
        assert db.execute(LOG_COUNT).fetchone() == (2,)

        db.execute("BEGIN IMMEDIATE")
        for id in (1,2,4,5,6):
            change(id,1,0,0,"trusted")
        db.commit()
        assert set(names(trust="1")) == {1,2,4,5,6}
        assert set(names(trust="0")) == {3,7}
        assert set(names(role="user",trust="1",status="active")) == {1,6}
        assert db.execute(COUNT,("", "user", "1", "active")).fetchone() == (2,)
        assert set(names(trust="1",status="suspended")) == {5}
        assert names(sort="status")[-1] == 4
        assert names(sort="status",direction="desc")[0] == 4
        assert set(names(sort="trust")[:2]) == {3,7}
        assert set(names(sort="trust",direction="desc")[:5]) == {1,2,4,5,6}
        assert policy(4) == ("blocked",0,0)
        assert policy(5) == ("suspended",0,0)
        assert policy(6) == ("active",1,1)
        assert db.execute(LOG_COUNT).fetchone() == (7,)
        assert {e[8] for e in db.execute(LOG,(50,0))} == {"role","moderation","trust"}
        assert all(e[13:15] == (0,1) for e in db.execute(LOG,(50,0)) if e[8] == "trust")
        print("PASS: filters, effective expiry, independent trust/sanctions, atomic bulk rollback and combined audit")
        # No loss of session/lease in ordinary mode when trust is removed.
        change(1,0,1,1)
        assert db.execute("SELECT COUNT(*) FROM page_edit_locks WHERE user_id=1").fetchone() == (1,)
        assert policy(1) == ("active",1,1)
        change(1,1,2,0)
        db.execute("UPDATE wiki_moderation_settings SET emergency_level=1")
        change(1,0,3,1)
        assert policy(1) == ("active",1,0)
        assert db.execute("SELECT COUNT(*) FROM page_edit_locks WHERE user_id=1").fetchone() == (0,)
        assert db.execute("SELECT * FROM user_sessions ORDER BY id").fetchall() == before["user_sessions"]
        change(2,0,1,1)
        assert policy(2) == ("active",1,1)
        db.commit()
        # A sanction form from before a trust change cannot overwrite it.
        assert db.execute(constant("UPDATE_MODERATION_SQL"),("blocked",None,1,0,3)).rowcount == 0
        assert db.execute(UPDATE,(1,1,0,3)).rowcount == 0
        db.rollback()
        assert_integrity(db)
        print("PASS: conditional lock release, session preservation, staff access, stale-form guards and integrity")


if __name__ == "__main__":
    main()
