"""Launch one isolated Windows application tree and sample its working set."""

import _winapi
import ctypes as C
from ctypes import wintypes as W
import msvcrt
import os
import subprocess


kernel = C.WinDLL("kernel32", use_last_error=True)


def bind(name, result, *arguments):
    function = getattr(kernel, name)
    function.restype = result
    function.argtypes = arguments
    return function


class ProcessMemory(C.Structure):
    _fields_ = [
        ("cb", W.DWORD), ("faults", W.DWORD),
        ("peak_working_set", C.c_size_t), ("working_set", C.c_size_t),
        ("peak_paged_pool", C.c_size_t), ("paged_pool", C.c_size_t),
        ("peak_nonpaged_pool", C.c_size_t), ("nonpaged_pool", C.c_size_t),
        ("pagefile", C.c_size_t), ("peak_pagefile", C.c_size_t),
    ]


class JobLimits(C.Structure):
    _fields_ = [
        ("process_time", C.c_longlong), ("job_time", C.c_longlong), ("flags", W.DWORD),
        ("min_working_set", C.c_size_t), ("max_working_set", C.c_size_t),
        ("active_process_limit", W.DWORD), ("affinity", C.c_size_t),
        ("priority_class", W.DWORD), ("scheduling_class", W.DWORD),
    ]


class ExtendedJobLimits(C.Structure):
    _fields_ = [
        ("limits", JobLimits), ("io_counters", C.c_ulonglong * 6),
        ("process_memory_limit", C.c_size_t), ("job_memory_limit", C.c_size_t),
        ("peak_process_memory", C.c_size_t), ("peak_job_memory", C.c_size_t),
    ]


create_job = bind("CreateJobObjectW", W.HANDLE, W.LPVOID, W.LPCWSTR)
assign_job = bind("AssignProcessToJobObject", W.BOOL, W.HANDLE, W.HANDLE)
terminate_job = bind("TerminateJobObject", W.BOOL, W.HANDLE, W.UINT)
query_job = bind("QueryInformationJobObject", W.BOOL, W.HANDLE, C.c_int, W.LPVOID, W.DWORD, W.LPVOID)
set_job = bind("SetInformationJobObject", W.BOOL, W.HANDLE, C.c_int, W.LPVOID, W.DWORD)
resume_thread = bind("ResumeThread", W.DWORD, W.HANDLE)
open_process = bind("OpenProcess", W.HANDLE, W.DWORD, W.BOOL, W.DWORD)
get_memory = bind("K32GetProcessMemoryInfo", W.BOOL, W.HANDLE, C.POINTER(ProcessMemory), W.DWORD)
query_image = bind("QueryFullProcessImageNameW", W.BOOL, W.HANDLE, W.DWORD, W.LPWSTR, C.POINTER(W.DWORD))


def image_name(pid):
    process = open_process(0x1000, False, pid)  # PROCESS_QUERY_LIMITED_INFORMATION
    if not process:
        return ""
    try:
        path = C.create_unicode_buffer(32768)
        size = W.DWORD(len(path))
        if query_image(process, 0, path, C.byref(size)):
            return os.path.basename(path.value).casefold()
        return ""
    finally:
        _winapi.CloseHandle(process)


class ApplicationProcess:
    def __init__(self, command, directory, env, log):
        self.job = create_job(None, None)
        if not self.job:
            raise C.WinError(C.get_last_error())
        self.process = None
        try:
            limits = ExtendedJobLimits()
            limits.limits.flags = 0x2000  # JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            if not set_job(self.job, 9, C.byref(limits), C.sizeof(limits)):
                raise C.WinError(C.get_last_error())
            startup = subprocess.STARTUPINFO()
            startup.dwFlags = _winapi.STARTF_USESTDHANDLES
            with open(os.devnull, "rb") as stdin, log.open("wb") as output:
                handles = [msvcrt.get_osfhandle(file.fileno()) for file in (stdin, output)]
                startup.hStdInput, startup.hStdOutput = handles
                startup.hStdError = startup.hStdOutput
                startup.lpAttributeList = {"handle_list": handles}
                for handle in handles:
                    os.set_handle_inheritable(handle, True)
                self.process, thread, _, _ = _winapi.CreateProcess(
                    None, subprocess.list2cmdline(command), None, None, True,
                    0x00000004 | subprocess.CREATE_NO_WINDOW,
                    env, str(directory), startup,  # CREATE_SUSPENDED until the whole tree belongs to the job
                )
                try:
                    if not assign_job(self.job, self.process) or resume_thread(thread) == 0xFFFFFFFF:
                        error = C.WinError(C.get_last_error())
                        _winapi.TerminateProcess(self.process, 1)
                        raise error
                finally:
                    _winapi.CloseHandle(thread)
        except BaseException:
            self.close()
            raise

    def pids(self):
        capacity = 32
        while True:
            class JobProcesses(C.Structure):
                _fields_ = [("assigned", W.DWORD), ("count", W.DWORD), ("pids", C.c_size_t * capacity)]

            processes = JobProcesses()
            if query_job(self.job, 3, C.byref(processes), C.sizeof(processes), None):
                return processes.pids[:processes.count]
            if C.get_last_error() != 234:  # ERROR_MORE_DATA
                raise C.WinError(C.get_last_error())
            capacity *= 2

    def working_set(self, pids):
        total = 0
        for pid in pids:
            process = open_process(0x0410, False, pid)  # PROCESS_QUERY_INFORMATION | PROCESS_VM_READ
            if not process:
                error = C.get_last_error()
                if error == 87 or pid not in self.pids():
                    continue
                raise C.WinError(error)
            try:
                memory = ProcessMemory(cb=C.sizeof(ProcessMemory))
                if get_memory(process, C.byref(memory), memory.cb):
                    total += memory.working_set
                else:
                    error = C.get_last_error()
                    if pid in self.pids():
                        raise C.WinError(error)
            finally:
                _winapi.CloseHandle(process)
        return total

    def exit_code(self):
        if _winapi.WaitForSingleObject(self.process, 0) == 0:
            return _winapi.GetExitCodeProcess(self.process)
        return None

    def close(self):
        try:
            terminate_job(self.job, 1)
        finally:
            if self.process is not None:
                _winapi.CloseHandle(self.process)
            _winapi.CloseHandle(self.job)
