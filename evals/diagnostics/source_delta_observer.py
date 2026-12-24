"""Trusted Linux-only benchmark source observer; never model/score input.

Instantiate with the trusted outer candidate output/work path. On the first
forwarded request pin its unique retained/quench-eval-* directory. Observe
*forwarded* request indexes; finish
only after the candidate stops and before injecting/running the hidden oracle.
No paths, individual hashes or file bytes are exported. A same-batch edit/revert
is unobservable; this is a first persisted-delta interval, not mutation time.
"""
from __future__ import annotations

import copy
import hashlib
import os
import stat
import threading
import time
from dataclasses import dataclass


@dataclass(frozen=True)
class Limits:
    files: int = 2048
    entries: int = 20000
    depth: int = 32
    file_bytes: int = 2 * 1024 * 1024
    total_bytes: int = 64 * 1024 * 1024
    scan_seconds: float = 0.75
    boundaries: int = 128


ISSUE_KEYS = ("symlinks", "hardlinks", "nonregular", "unreadable", "races", "limits")
EXCLUDED = {"node_modules", "target", "dist", "build", "out", "coverage", "cache", "__pycache__", "venv", "tmp", "temp", "logs", "log", "artifacts", "benchmark-results"}
SOURCE_EXTS = {"rs", "py", "js", "mjs", "cjs", "ts", "tsx", "jsx", "html", "htm", "css", "scss", "less", "vue", "svelte", "go", "c", "h", "cpp", "hpp", "cc", "java", "kt", "kts", "cs", "swift", "rb", "php", "sql", "sh", "ps1", "zig", "lua", "scala", "dart"}
MANIFESTS = {"Cargo.toml", "package.json", "pyproject.toml", "tsconfig.json"}


def _excluded(name: str) -> bool:
    low = name.lower()
    return low.startswith(".") or low in EXCLUDED


def _source(name: str) -> bool:
    return name in MANIFESTS or ("." in name and name.rpartition(".")[2].lower() in SOURCE_EXTS)


def _identity(meta):
    return meta.st_dev, meta.st_ino


def _stable(before, after):
    return (_identity(before), before.st_mode, before.st_size, before.st_mtime_ns, before.st_ctime_ns, before.st_nlink) == (
        _identity(after), after.st_mode, after.st_size, after.st_mtime_ns, after.st_ctime_ns, after.st_nlink)


def _open_root(path: str) -> int:
    """Pin each component of a trusted absolute path without following links."""
    if not path.startswith("/") or os.path.normpath(path) != path or path == "/":
        raise OSError("invalid trusted candidate path")
    flags = os.O_PATH | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC
    fd = os.open("/", flags)
    try:
        for name in path.split("/")[1:]:
            if name in ("", ".", ".."):
                raise OSError("invalid candidate path component")
            child = os.open(name, flags, dir_fd=fd)
            os.close(fd)
            fd = child
        return fd
    except BaseException:
        os.close(fd)
        raise


def _child(parent: int, name: str) -> int:
    if not name or name in (".", "..") or "/" in name or "\x00" in name:
        raise OSError("invalid directory component")
    # O_PATH with O_NOFOLLOW pins the link inode itself, not its target.
    # fstat before reopening any object for content access.
    return os.open(name, os.O_PATH | os.O_NOFOLLOW | os.O_CLOEXEC, dir_fd=parent)


def _reopen(fd: int, directory: bool = False) -> int:
    # Kernel-controlled procfs link to a still-owned descriptor, NOT a candidate path.
    flags = os.O_RDONLY | os.O_CLOEXEC | os.O_NONBLOCK
    if directory:
        flags |= os.O_DIRECTORY
    return os.open(f"/proc/self/fd/{fd}", flags)


class _Snapshot:
    def __init__(self):
        self.files = {}  # internal only: tuple[str,...] -> sha256 digest
        self.read_bytes = 0
        self.issues = dict.fromkeys(ISSUE_KEYS, 0)

    @property
    def complete(self):
        return not any(self.issues.values())


def _scan(root_fd: int, chain_matches, limits: Limits) -> _Snapshot:
    result = _Snapshot()
    deadline = time.monotonic() + limits.scan_seconds
    entries = 0

    def exhausted():
        if entries >= limits.entries or time.monotonic() >= deadline or result.read_bytes >= limits.total_bytes:
            result.issues["limits"] += 1
            return True
        return False

    def regular(pinned, before, relative):
        if before.st_nlink != 1:
            result.issues["hardlinks"] += 1
            return
        if len(result.files) >= limits.files or before.st_size > limits.file_bytes or before.st_size > limits.total_bytes - result.read_bytes:
            result.issues["limits"] += 1
            return
        fd = _reopen(pinned)
        try:
            reopened = os.fstat(fd)
            if not stat.S_ISREG(reopened.st_mode) or reopened.st_nlink != 1 or not _stable(before, reopened):
                result.issues["races"] += 1
                return
            digest = hashlib.sha256()
            remaining = before.st_size
            while remaining:
                if time.monotonic() >= deadline:
                    result.issues["limits"] += 1
                    return
                block = os.read(fd, min(16384, remaining))
                if not block:
                    result.issues["races"] += 1
                    return
                remaining -= len(block)
                result.read_bytes += len(block)
                digest.update(block)
            if not _stable(before, os.fstat(fd)):
                result.issues["races"] += 1
                return
            result.files[relative] = digest.digest()
        finally:
            os.close(fd)

    def directory(pinned, prefix, depth):
        nonlocal entries
        if depth > limits.depth or exhausted():
            result.issues["limits"] += 1
            return
        before = os.fstat(pinned)
        if not stat.S_ISDIR(before.st_mode):
            result.issues["nonregular"] += 1
            return
        scan_fd = _reopen(pinned, True)
        try:
            if _identity(before) != _identity(os.fstat(scan_fd)):
                result.issues["races"] += 1
                return
            with os.scandir(scan_fd) as iterator:
                for entry in iterator:
                    if exhausted():
                        break
                    entries += 1
                    name = entry.name
                    if _excluded(name):
                        continue
                    try:
                        child = _child(pinned, name)
                        try:
                            meta = os.fstat(child)
                            relative = prefix + (name,)
                            if stat.S_ISLNK(meta.st_mode):
                                result.issues["symlinks"] += 1
                            elif stat.S_ISDIR(meta.st_mode):
                                directory(child, relative, depth + 1)
                            elif not stat.S_ISREG(meta.st_mode):
                                result.issues["nonregular"] += 1
                            elif _source(name):
                                regular(child, meta, relative)
                        finally:
                            os.close(child)
                    except OSError:
                        result.issues["unreadable"] += 1
        finally:
            os.close(scan_fd)
            if not _stable(before, os.fstat(pinned)):
                result.issues["races"] += 1

    try:
        if not chain_matches():
            result.issues["races"] += 1
            return result
        directory(root_fd, (), 0)
        if not chain_matches():
            result.issues["races"] += 1
    except OSError:
        result.issues["unreadable"] += 1
    return result


def _counts(current: _Snapshot, baseline: _Snapshot):
    return {"changed": sum(path in baseline.files and baseline.files[path] != digest for path, digest in current.files.items()),
            "added": sum(path not in baseline.files for path in current.files),
            "deleted": sum(path not in current.files for path in baseline.files)}


class SourceDeltaObserver:
    """Call from trusted runner only. No model-controlled path/flag accepted."""
    def __init__(self, candidate_outer_path: str | os.PathLike, *, limits: Limits = Limits()):
        self._lock = threading.Lock()
        self._start = time.monotonic_ns()
        self._path = os.fspath(candidate_outer_path)
        self._limits = limits
        self._outer_fd = None
        self._retained_fd = None
        self._root_fd = None
        self._root_name = None
        self._baseline_attempted = False
        self._identity_failed = False
        self._baseline = None
        self._last_unchanged = 0
        self._unknown_prior = False
        self._last_index = 0
        self._done = False
        self._report = {"status": "complete", "scope": "forwarded_request_and_terminal", "baseline_files": None, "baseline_bytes": None, "baseline_completed_ms": None,
                        "forwarded_request_boundaries": 0, "observations": 0, "unknown_observations": 0, "issues": dict.fromkeys(ISSUE_KEYS, 0), "first_delta": None, "last_boundary_delta": None, "terminal_delta": None}
        if not hasattr(os, "O_PATH"):
            self._report["status"] = "unsupported"
            return
        try:
            self._outer_fd = _open_root(self._path)
        except (OSError, ValueError, TypeError):
            self._report["issues"]["unreadable"] += 1
            self._unknown()

    def _ms(self):
        return (time.monotonic_ns() - self._start) // 1_000_000

    def _add_issues(self, snapshot):
        for key in ISSUE_KEYS:
            self._report["issues"][key] += snapshot.issues[key]

    def _unknown(self):
        self._report["status"] = "unknown"
        self._report["unknown_observations"] += 1
        if self._report["first_delta"] is None:
            self._unknown_prior = True

    @staticmethod
    def _directory_child(parent, name):
        if not name or name in (".", "..") or "/" in name or "\x00" in name:
            raise OSError("invalid trusted directory component")
        return os.open(name, os.O_PATH | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC, dir_fd=parent)

    def _chain_matches(self):
        if self._identity_failed:
            return False
        try:
            matched = self._check_chain()
        except OSError:
            matched = False
        # Once the real retained chain disappears or changes identity, retire
        # its observation permanently. Never repin a new root or resume after
        # a candidate swaps the original name back.
        if not matched:
            self._identity_failed = True
        return matched

    def _check_chain(self):
        if self._outer_fd is None or self._retained_fd is None or self._root_fd is None:
            return False
        outer = _open_root(self._path)
        try:
            if _identity(os.fstat(outer)) != _identity(os.fstat(self._outer_fd)):
                return False
            retained = self._directory_child(outer, "retained")
            try:
                if _identity(os.fstat(retained)) != _identity(os.fstat(self._retained_fd)):
                    return False
                root = self._directory_child(retained, self._root_name)
                try:
                    return _identity(os.fstat(root)) == _identity(os.fstat(self._root_fd))
                finally:
                    os.close(root)
            finally:
                os.close(retained)
        finally:
            os.close(outer)

    def _baseline_once(self):
        # Called exactly once, at the first actual forwarded request. No retry
        # with a different root if the retained directory is absent or ambiguous.
        self._baseline_attempted = True
        self._report["observations"] += 1
        if self._outer_fd is None:
            self._unknown()
            return
        try:
            self._retained_fd = self._directory_child(self._outer_fd, "retained")
            listing = _reopen(self._retained_fd, True)
            try:
                names = []
                deadline = time.monotonic() + self._limits.scan_seconds
                with os.scandir(listing) as entries:
                    for n, entry in enumerate(entries):
                        if n >= self._limits.entries or time.monotonic() >= deadline:
                            self._report["issues"]["limits"] += 1
                            self._unknown()
                            return
                        if entry.name.startswith("quench-eval-"):
                            names.append(entry.name)
                            if len(names) > 1:
                                self._report["issues"]["races"] += 1
                                self._unknown()
                                return
                if len(names) != 1:
                    self._report["issues"]["unreadable"] += 1
                    self._unknown()
                    return
                self._root_name = names[0]
            finally:
                os.close(listing)
            self._root_fd = self._directory_child(self._retained_fd, self._root_name)
            baseline = _scan(self._root_fd, self._chain_matches, self._limits)
            self._add_issues(baseline)
            if baseline.complete:
                self._baseline = baseline
                self._report["baseline_files"] = len(baseline.files)
                self._report["baseline_bytes"] = baseline.read_bytes
                self._last_unchanged = self._ms()
                self._report["baseline_completed_ms"] = self._last_unchanged
                self._report["last_boundary_delta"] = {"changed": 0, "added": 0, "deleted": 0}
            else:
                self._unknown()
        except (OSError, ValueError, TypeError):
            self._report["issues"]["unreadable"] += 1
            self._unknown()

    def _capture(self, index):
        if self._report["status"] == "unsupported":
            return
        self._report["observations"] += 1
        if index is not None:
            self._report["last_boundary_delta"] = None
        if self._root_fd is None or self._baseline is None:
            self._unknown()
            return
        try:
            current = _scan(self._root_fd, self._chain_matches, self._limits)
        except (OSError, ValueError, TypeError):
            self._report["issues"]["unreadable"] += 1
            self._unknown()
            return
        self._add_issues(current)
        if not current.complete:
            self._unknown()
            return
        counts = _counts(current, self._baseline)
        now = self._ms()
        if self._report["first_delta"] is None:
            if any(counts.values()):
                self._report["first_delta"] = {"boundary": "terminal" if index is None else "forwarded_request", "forwarded_request_index": index, "not_before_ms": self._last_unchanged, "observed_ms": now, "unknown_prior": self._unknown_prior, **counts}
            else:
                self._last_unchanged = now
        if index is None:
            self._report["terminal_delta"] = counts
        else:
            self._report["last_boundary_delta"] = counts

    def observe(self, forwarded_index: int):
        """Immediately before a real forwarded request (including retry/child)."""
        with self._lock:
            if self._done:
                return copy.deepcopy(self._report)
            if type(forwarded_index) is not int or forwarded_index <= self._last_index:
                if self._report["status"] != "unsupported":
                    self._unknown()
                return copy.deepcopy(self._report)
            self._last_index = forwarded_index
            self._report["forwarded_request_boundaries"] += 1
            if self._report["status"] != "unsupported" and not self._baseline_attempted:
                self._baseline_once()
            elif self._report["forwarded_request_boundaries"] > self._limits.boundaries:
                if self._report["status"] != "unsupported":
                    self._report["issues"]["limits"] += 1
                    self._report["last_boundary_delta"] = None
                    self._unknown()
            else:
                self._capture(forwarded_index)
            return copy.deepcopy(self._report)

    def _close_fds(self):
        for attr in ("_root_fd", "_retained_fd", "_outer_fd"):
            fd = getattr(self, attr)
            if fd is not None:
                os.close(fd)
                setattr(self, attr, None)
        self._baseline = None
        self._done = True

    def finish(self, *, candidate_stopped: bool = True):
        """Before hidden oracle; never inspect an active candidate at terminal."""
        with self._lock:
            if not self._done:
                if candidate_stopped and self._baseline_attempted:
                    self._capture(None)
                elif self._report["status"] != "unsupported":
                    self._unknown()
                self._close_fds()
            return copy.deepcopy(self._report)

    def close(self):
        """Close descriptors without reading; terminal observation unknown."""
        return self.finish(candidate_stopped=False)

    def report(self):
        with self._lock:
            return copy.deepcopy(self._report)
