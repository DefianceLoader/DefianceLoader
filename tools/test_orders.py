"""Execute order hooks through their actual call-site register/stack ABI.

The real payload wrappers run via patched module instructions, with completed
command-local arrays or the native transport dispatcher and its member loop.
Guard cells and register snapshots catch stack, count and resume-flag errors.
"""
import ctypes, json, pathlib, sys, struct
from ctypes import wintypes
import keystone
sys.path.insert(0, "tools")
from pe import Image

ks = keystone.Ks(keystone.KS_ARCH_X86, keystone.KS_MODE_64)
asm = lambda text: bytes(ks.asm(text.encode())[0])

kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
kernel32.VirtualAlloc.restype = ctypes.c_void_p
kernel32.VirtualAlloc.argtypes = [ctypes.c_void_p, ctypes.c_size_t, wintypes.DWORD, wintypes.DWORD]
HEAP = []


def scratch(size):
    addr = kernel32.VirtualAlloc(None, max(size, 8), 0x3000, 0x40)
    if not addr:
        raise OSError("VirtualAlloc failed")
    HEAP.append(addr)
    return addr


def blob(data, size=None):
    addr = scratch(size or len(data))
    ctypes.memmove(addr, data, len(data))
    return addr


def words(values):
    return blob(b"".join(int(v).to_bytes(8, "little") for v in values))


def poke(addr, offset, value, width=8):
    ctypes.memmove(addr + offset, int(value).to_bytes(width, "little"), width)


def peek(addr, offset=0, width=8):
    return int.from_bytes((ctypes.c_char * width).from_address(addr + offset).raw, "little")


STUB_FACETS = blob(asm("mov rax, qword ptr [rcx + 0x110]; ret"))
STUB_SELECTED = blob(asm("movzx eax, byte ptr [rcx + 0x10]; ret"))
# The entity kind test (vt+98): the soldier bit 0x20 answers from +118.
STUB_KIND = blob(asm("xor eax, eax; cmp edx, 0x20; jne other; movzx eax, byte ptr [rcx + 0x118]; other: ret"))


def entity(marked=None, prone=False, soldier=True):
    """Use the real selection getter, including disabled and deselected parents.
    A marked member (not None) also has a posture facet, whose target (+74) is
    prone (3) when `prone`, else standing (1)."""
    vt = [0] * 32
    vt[0x98 // 8] = STUB_KIND
    vt[0xb0 // 8] = STUB_FACETS
    obj = blob(bytes(bytearray(0x120)), 0x120)
    poke(obj, 0, words(vt))
    poke(obj, 0x118, int(soldier), 1)
    if marked is not None:
        selectable_vt = [0] * 16
        selectable_vt[0x58 // 8] = SELECTED_GETTER
        selectable = scratch(0x40)
        poke(selectable, 0, words(selectable_vt))
        poke(selectable, 0x18, int(marked != "disabled"), 1)
        poke(selectable, 0x30, int(marked is True or isinstance(marked, str)), 1)
        parent = scratch(0x20)
        poke(parent, 0, words([0]*11 + [STUB_SELECTED]))
        poke(parent, 0x10, int(marked != "deselected"), 1)
        poke(selectable, 0x28, parent)
        facets = blob(bytes(bytearray(0x60)), 0x60)
        poke(facets, 0x50, selectable)
        posture = scratch(0x80)
        poke(posture, 0x74, 3 if prone else 1, 4)
        poke(facets, 0x58, posture)
        poke(obj, 0x110, facets)
    return obj


def pin(member):
    """The prone pin on a member's selectable facet: (+31 posture, +32 marker)."""
    selectable = peek(peek(member, 0x110), 0x50)
    return peek(selectable, 0x31, 1), peek(selectable, 0x32, 2)



# An attack order as the dispatcher reads it: [rsp+50] -> cell -> handle
# (+10 order) -> order (+28 target reference) -> reference (+10 target
# facet) -> vt+68, the target kind.
def attack_order(kind):
    target_vt = [0] * 16
    target_vt[0x68 // 8] = blob(asm(f"mov eax, {kind}; ret"))
    target = scratch(0x20)
    poke(target, 0, words(target_vt))
    reference = scratch(0x20)
    poke(reference, 0x10, target)
    order = scratch(0x30)
    poke(order, 0x28, reference)
    handle = scratch(0x20)
    poke(handle, 0x10, order)
    return words([handle])


# ai_can_attack(kind, enabled only): a target kind is recorded at +10/+14 and
# answered from +8; any kind (0xffffe7ff) is recorded at +15 and answered from +9.
AI_CAN_ATTACK = blob(asm("cmp edx, 0xffffe7ff; je any; "
                         "mov dword ptr [rcx + 0x10], edx; mov byte ptr [rcx + 0x14], r8b; "
                         "movzx eax, byte ptr [rcx + 8]; ret; "
                         "any: mov byte ptr [rcx + 0x15], r8b; movzx eax, byte ptr [rcx + 9]; ret"))


def armed(capable):
    """An unmarked member whose AI answers ai_can_attack with `capable`: True
    for the target's kind, "any" only for some other kind, False for none."""
    vt = [0] * 0x80
    vt[0x390 // 8] = AI_CAN_ATTACK
    ai = scratch(0x20)
    poke(ai, 0, words(vt))
    poke(ai, 8, int(capable is True), 1)
    poke(ai, 9, int(bool(capable)), 1)
    obj = entity()
    facets = blob(bytes(bytearray(0x60)), 0x60)
    poke(facets, 0x28, ai)
    poke(obj, 0x110, facets)
    return obj, ai


descriptor = json.loads(pathlib.Path("out/payload.json").read_text())
payload = blob(pathlib.Path("out/payload.bin").read_bytes())
SELECTED_GETTER = payload + next(h["hook_entry"] for h in descriptor["detours"]
                                if h["hook_rva"] == 0x4491c0)
image = Image()
failures = 0

def check(condition, label):
    global failures
    if not condition:
        failures += 1
        print("FAIL", label)

def attack_trampoline(order_handle, count_register, site, order_cell):
    return f"""
            push rbx
            push rbp
            push rsi
            push rdi
            push r12
            push r13
            push r14
            push r15
            sub rsp, 0x160
            mov rbx, r8
            mov r12, rdx
            mov r15, rdx
            lea rbp, [rsp + 0x80]
            mov rsi, rcx
            xor r9d, r9d
        copy_members:
            cmp r9, r15
            jae copied_members
            mov rax, qword ptr [rsi + r9*8]
            mov qword ptr [rbp + r9*8 - 0x10], rax
            inc r9
            jmp copy_members
        copied_members:
            mov qword ptr [rsp + 0x68], 0x76543210
            mov qword ptr [rsp + 0xf0], 0x76543210
            mov rax, {order_cell}
            mov qword ptr [rsp + 0x48], rax
            mov r13, {order_handle}
            mov {count_register}, r12
            mov r10, {site}
            call r10
            mov qword ptr [rbx], rax
            mov qword ptr [rbx + 8], r13
            mov qword ptr [rbx + 0x10], rdi
            mov qword ptr [rbx + 0x110], r12
            mov rax, qword ptr [rsp + 0x68]
            mov qword ptr [rbx + 0x20], rax
            mov rax, qword ptr [rsp + 0xf0]
            mov qword ptr [rbx + 0x28], rax
            xor r9d, r9d
        copy_back:
            cmp r9, r15
            jae finished
            mov rax, qword ptr [rbp + r9*8 - 0x10]
            mov qword ptr [rbx + r9*8 + 0x30], rax
            inc r9
            jmp copy_back
        finished:
            add rsp, 0x160
            pop r15
            pop r14
            pop r13
            pop r12
            pop rdi
            pop rsi
            pop rbp
            pop rbx
            ret
    """


# Members fit in the same 16-pointer stack array used by the stock dispatcher.
# The order handle and attack continuation sentinel exercise displaced loads.
for feature, count_register, rva in [(8, "r13", 0x43bab9), (9, "rax", 0x43c6cd)]:
    hook = next(c for c in descriptor["pose_calls"] if c["pose_site"] == rva)
    before = bytes.fromhex(hook["pose_before"])
    assert image.read(hook["pose_site"], len(before)) == before
    # The attack filter reads the order through [rsp+50]; a target of kind
    # 0x10 lets every member without an AI through.
    order_cell = attack_order(0x10) if feature == 8 else 0x12345678
    for handle_value in (0, 0x12345678):
        order_handle = words([handle_value])
        # A near call + descriptor tail, exactly as installed in logic.dll.
        site = scratch(64)
        patch = b"\xe8" + struct.pack("<i", payload + hook["pose_entry"] - site - 5)
        patch += bytes.fromhex(hook["pose_tail"])
        # Capture flags before any flag-changing instruction executes.
        patch += asm("setz byte ptr [rbx + 0x18]; ret")
        ctypes.memmove(site, patch, len(patch))
        trampoline = blob(asm(attack_trampoline(order_handle, count_register, site, order_cell)))
        run = ctypes.CFUNCTYPE(None, ctypes.c_void_p, ctypes.c_size_t, ctypes.c_void_p)(trampoline)
        cases = [[], [False]*4, [True]*4, [False,True,False,False],
                 [True,False,True,False], [False,False,False,True],
                 [True], [False], [None,True,False], [None,False],
                 [True,False]*8, [True,"disabled","deselected",False],
                 ["disabled","deselected"]]
        for marks in cases:
            members = [entity(m) for m in marks]
            # Include an actual null member separately from a missing facet.
            for null_member in (False, True):
                current = ([0] + members) if null_member else members
                if len(current) > 16:
                    continue
                source = words(current)
                output = scratch(0x130)
                run(source, len(current), output)
                expected = [m for m, selected in zip(members, marks) if selected is True]
                if not expected:
                    expected = current
                count = peek(output, 8 if feature == 8 else 0)
                label = f"site={rva:x} feature={feature} marks={marks} null={null_member} handle={handle_value}"
                check(count == len(expected), label + " count")
                check([peek(output, 0x30+i*8) for i in range(count)] == expected, label + " members")
                check([peek(source, i*8) for i in range(len(current))] == current, label + " source untouched")
                check(peek(output, 0x20) == 0x76543210 and peek(output, 0x28) == 0x76543210, label + " guards")
                check(all(pin(m) == (0, 0) for m, mark in zip(members, marks) if mark is not None),
                      label + " standing members stay unpinned")
                if feature == 8:
                    check(peek(output) == order_cell, label + " displaced load")
                else:
                    check(peek(output, 8) == order_handle and peek(output, 0x10) == handle_value, label + " displaced registers")
                    check(peek(output, 0x18, 1) == (handle_value == 0), label + " resume flags")
        if feature == 9 and handle_value == 0:
            # Building entry by a subset: an unmarked soldier lying prone is
            # pinned prone, so the squad's cleared prone flag does not stand
            # him up. Entrants, standing soldiers and other kinds stay unpinned,
            # and so does everyone when the whole squad (or nobody) is marked.
            for marks, prone, soldier in [
                    ([True, False, False, False], [True, True, False, True], [True, True, True, False]),
                    ([True, True], [True, True], [True, True]),
                    ([False, False], [True, True], [True, True]),
                    ([True, "disabled", False], [True, True, True], [True, True, True])]:
                members = [entity(m, p, s) for m, p, s in zip(marks, prone, soldier)]
                source = words(members)
                output = scratch(0x130)
                run(source, len(members), output)
                subset = any(m is True for m in marks) and not all(m is True for m in marks)
                label = f"garrison pins marks={marks} prone={prone} soldier={soldier}"
                for m, mark, p, s in zip(members, marks, prone, soldier):
                    want = (3, 0x7a5e) if subset and mark is not True and p and s else (0, 0)
                    check(pin(m) == want, label + f" pin {pin(m)}")
                expected = [m for m, mark in zip(members, marks) if mark is True] if subset else members
                check([peek(output, 0x30 + i*8) for i in range(peek(output))] == expected, label + " members")
        if feature == 8 and handle_value == 0:
            # Attack never pins, whatever the posture.
            members = [entity(True, True), entity(False, True)]
            run(words(members), 2, scratch(0x130))
            check(all(pin(m) == (0, 0) for m in members), "attack leaves prone members unpinned")
        if feature != 8 or handle_value:
            continue
        # A member with no enabled ammunition for any kind is left out: he
        # would fire his chambered round, then stop. One whose enabled
        # ammunition only lacks the target's kind is kept: forcing it is the
        # player's call. Ground
        # targets (kind 0x800) keep the dispatcher's own check; so does an
        # order without a target.
        for kind, cell in [(0x10, attack_order(0x10)), (0x800, attack_order(0x800)),
                           (0x10, words([0]))]:
            for capable in ([True, False, True], [False, False], [True], ["any", False, True]):
                pairs = [armed(c) for c in capable]
                members = [m for m, _ in pairs]
                source = words(members)
                output = scratch(0x130)
                runner = ctypes.CFUNCTYPE(None, ctypes.c_void_p, ctypes.c_size_t, ctypes.c_void_p)(
                    blob(asm(attack_trampoline(order_handle, count_register, site, cell))))
                runner(source, len(members), output)
                filtered = kind != 0x800 and peek(cell) != 0
                expected = [m for m, c in zip(members, capable) if c] if filtered else members
                count = peek(output, 8)
                label = f"attack capability kind={kind:#x} capable={capable} target={peek(cell) != 0}"
                check(count == len(expected), label + " count")
                check([peek(output, 0x30 + i*8) for i in range(count)] == expected, label + " members")
                if filtered:
                    check(all(peek(ai, 0x10, 4) == kind and peek(ai, 0x14, 1) == 1 for _, ai in pairs),
                          label + " asks with the target kind and enabled ammunition only")
                    check(all(peek(ai, 0x15, 1) == (0 if c is True else 1)
                              for (_, ai), c in zip(pairs, capable)),
                          label + " asks about any kind only when the target's kind fails")
# Building-panel exit and both facing paths use occupants without selection.
for rva, dest in [(0x107906, "rdi"), (0x107e30, "rbx"),
                  (0x10f806, "rbx"), (0x319cd4, "rbx")]:
    hook = next(c for c in descriptor["pose_calls"] if c["pose_site"] == rva)
    before = bytes.fromhex(hook["pose_before"])
    assert image.read(rva, len(before)) == before
    site = scratch(128)
    patch = b"\xe8" + struct.pack("<i", payload + hook["pose_entry"] - site - 5)
    patch += bytes.fromhex(hook["pose_tail"])
    patch += asm(f"""
        setz byte ptr [r12 + 0x18]
        mov qword ptr [r12], {dest}
        jz done
        mov rax, qword ptr [{dest} + 0x38]
        mov qword ptr [r12 + 8], rax
        mov rax, qword ptr [{dest} + 0x40]
        mov qword ptr [r12 + 0x10], rax
    done:
        ret
    """)
    ctypes.memmove(site, patch, len(patch))
    trampoline = blob(asm(f"""
        push rbx
        push rdi
        push r12
        sub rsp, 0x28
        mov r12, rdx
        mov rax, rcx
        mov r10, {site}
        call r10
        add rsp, 0x28
        pop r12
        pop rdi
        pop rbx
        ret
    """))
    run_exit = ctypes.CFUNCTYPE(None, ctypes.c_void_p, ctypes.c_void_p)(trampoline)
    for occupants in ([], [entity(False)], [entity(False), entity(True), entity(False)]):
        # Distinct handles model occupants from multiple squads. The associated
        # squad list deliberately contains different units.
        refs = [words([0, 0, member]) for member in occupants]
        array = words(refs)
        active = scratch(0x1c0)
        poke(active, 0x1a8, array)
        poke(active, 0x1b0, array + len(refs)*8)
        tangible = scratch(0x168)
        poke(tangible, 0x160, active)
        selectable = scratch(0x48)
        outsiders = words([entity(True), entity(False)])
        poke(selectable, 0x38, outsiders)
        poke(selectable, 0x40, outsiders + 16)
        facets = scratch(0x60)
        poke(facets, 0x10, tangible)
        poke(facets, 0x50, selectable)
        for missing in ("none", "active", "tangible", "facets"):
            poke(tangible, 0x160, 0 if missing == "active" else active)
            poke(facets, 0x10, 0 if missing == "tangible" else tangible)
            output = scratch(0x20)
            run_exit(0 if missing == "facets" else facets, output)
            label = f"building command {rva:x} occupants={len(refs)} missing={missing}"
            valid = missing == "none"
            check(peek(output) == (active + 0x170 if valid else 0), label + " view")
            check(peek(output, 0x18, 1) == int(not valid), label + " flags")
            if valid:
                check(peek(output, 8) == array and peek(output, 0x10) == array + len(refs)*8, label + " bounds")
                check([peek(peek(output, 8), i*8) for i in range(len(refs))] == refs, label + " occupants only")
            check(peek(selectable, 0x38) == outsiders and peek(active, 0x1a8) == array, label + " source untouched")
# Run the actual stock hasPlacesForUnits function, with its real reservation
# traversal/deduplication/faction filtering. Only allocation and world lookup
# are fixtures. This catches errors that a Python copy of its formula misses.
native = scratch(0x690000)
ctypes.memmove(native + 0x65060, image.read(0x65060, 0x360), 0x360)

def near_call(site, target):
    return b"\xe8" + struct.pack("<i", target - site - 5)

@ctypes.CFUNCTYPE(None, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p)
def append_reservation(vector, end, value):
    begin = peek(vector)
    old = [peek(begin, n) for n in range(0, peek(vector, 8) - begin, 8)]
    array = words(old + [peek(value)])
    for offset, address in [(0, array), (8, array + 8*(len(old)+1)), (16, array + 8*(len(old)+1))]:
        poke(vector, offset, address)

for at, target in [(0x65117, blob(asm("mov rax, rcx; ret"))),
                   (0x652a9, ctypes.cast(append_reservation, ctypes.c_void_p).value),
                   (0x6539d, blob(asm("ret")))]:
    # A local absolute-jump relay keeps callback addresses outside rel32 safe.
    relay = blob(b"\xff\x25\x00\x00\x00\x00" + struct.pack("<Q", target))
    ctypes.memmove(native + at, near_call(native + at, relay), 5)

for fixup in descriptor["rel_fixups"]:
    if fixup.get("rel_feature") == 9:
        address = payload + fixup["rel_offset"]
        ctypes.memmove(address, struct.pack("<i", native + fixup["rel_target"] - address - 4), 4)

def install_order_site(rva):
    hook = next(c for c in descriptor["pose_calls"] if c["pose_site"] == rva)
    assert image.read(rva, len(bytes.fromhex(hook["pose_before"]))) == bytes.fromhex(hook["pose_before"])
    patch = near_call(native + rva, payload + hook["pose_entry"]) + bytes.fromhex(hook["pose_tail"])
    ctypes.memmove(native + rva, patch, len(patch))
    return payload + hook["pose_entry"]

install_order_site(0x65355)
has_places = ctypes.CFUNCTYPE(ctypes.c_uint8, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t)(native + 0x65060)
get_field = blob(asm("mov rax, qword ptr [rcx + 0x110]; ret"))
get_order_owner = blob(asm("mov rax, qword ptr [rcx + 0x18]; ret"))
# Same faction is friendly; different faction is the native excluded value 5.
relation = blob(asm("xor eax, eax; cmp edx, r8d; je done; mov eax, 5; done: ret"))
context_vt = [0]*24
context_vt[0xb0//8] = relation
context = words([words(context_vt)])

def capacity_unit(faction=1):
    unit = entity(False)
    ownership = scratch(0x180)
    poke(ownership, 0x118, faction, 4)
    poke(peek(unit, 0x110), 0x20, ownership)
    return unit

def reservation_list(owners):
    head = scratch(0x18)
    previous = head
    for owner in owners:
        order_vt = [0]*13
        order_vt[0x60//8] = get_order_owner
        order = words([words(order_vt), 0, 0, owner])
        ref = words([0, 10, order])  # non-final reference: no destructor fixture
        node = words([head, previous, ref])
        poke(previous, 0, node)
        previous = node
    poke(previous, 0, head)
    poke(head, 8, previous)
    return head

def capacity_building(capacity, owners, blocked=0):
    building = scratch(0x218)
    entity_vt = [0]*24
    entity_vt[0x78//8] = get_field
    obj = scratch(0x118)
    poke(obj, 0, words(entity_vt))
    poke(obj, 0x110, context)
    poke(building, 0x90, words([0, 10, obj]))
    poke(building, 0xe0, 0x100000)
    poke(building, 0xe8, 0x100000 + capacity*0xb8)
    poke(building, 0x188, reservation_list(owners))
    poke(building, 0x190, len(owners))
    poke(building, 0x208, blocked, 2)
    return building

first = [capacity_unit() for _ in range(5)]
second = [capacity_unit() for _ in range(5)]
building = capacity_building(7, first)
check(not has_places(building, words(second), 5), "stock whole-squad predicate rejects 5 with 2 places")
for rva in (0x10aa5f, 0x10ac2b):
    entry = install_order_site(rva)
    command = ctypes.CFUNCTYPE(ctypes.c_uint8, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t)(entry)
    check(command(building, words(second), 5), f"partial command {rva:x} accepts 2 free places")
    check(not command(capacity_building(7, first + second[:2]), words(second[2:]), 3), "full building rejects outside candidates")
    check(command(capacity_building(7, first + second[:2]), words(second[:2]), 2), "occupants can receive facing orders when full")
    check(not command(building, words([]), 0), "empty command rejected")
    check(not command(building, 0, 5), "missing array rejected")
    check(not command(0, words(second), 5), "missing building rejected")
    check(command(building, words([0, second[0]]), 2), "null candidates skipped")

for rva, state_register in [(0xa6b9d, "r15"), (0xaac73, "r14")]:
    entry = install_order_site(rva)
    trampoline = blob(asm(f"""
        push {state_register}
        push rdi
        push r12
        push r13
        sub rsp, 8
        sub rsp, 0x20
        mov {state_register}, rdx
        mov rdx, r8
        mov r13, r9
        mov rax, {entry}
        call rax
        mov qword ptr [r13], {"rdi" if rva == 0xa6b9d else "r12"}
        add rsp, 0x20
        add rsp, 8
        pop r13
        pop r12
        pop rdi
        pop {state_register}
        ret
    """))
    state_check = ctypes.CFUNCTYPE(ctypes.c_uint8, ctypes.c_void_p, ctypes.c_void_p,
                                  ctypes.c_void_p, ctypes.c_void_p)(trampoline)
    admitted = list(first)
    for index, unit in enumerate(second):
        ai_vt = [0]*11
        ai_vt[0x50//8] = get_field
        ai = scratch(0x118)
        poke(ai, 0, words(ai_vt))
        poke(ai, 0x110, unit)
        state = words([0, 0, words([0, 10, ai])])
        copied = words(first)
        count = scratch(8)
        allowed = bool(state_check(capacity_building(7, admitted), state, copied, count))
        check(allowed == (index < 2), f"individual state {rva:x} admission {index}")
        expected_count = int(allowed) if rva == 0xa6b9d else 1
        check(peek(count) == expected_count and peek(copied) == unit,
              "failure skips squad retreat / restricts individual cleanup to owner")
        check([peek(copied, j*8) for j in range(1, 5)] == first[1:], "copied array tail untouched")
        if allowed:
            admitted.append(unit)
    check(len(admitted) == 7, "five plus five fills exactly seven places")
    check(not state_check(building, words([0, 0, 0]), copied, count), "missing state owner rejected")
    check(peek(count) == 0, "missing owner disables native squad cleanup")

# Use real native traversal to check duplicates, self exclusion, faction rules,
# and unsigned underflow when a building loses usable places.
unit = second[0]
check(has_places(capacity_building(2, [first[0], first[0]]), words([unit]), 1), "duplicate reservation counts once")
check(has_places(capacity_building(1, [unit]), words([unit]), 1), "own reservation not counted twice")
check(has_places(capacity_building(1, [capacity_unit(2)]), words([unit]), 1), "native faction filtering retained")
check(not has_places(capacity_building(2, first), words([unit]), 1), "over-reserved save does not underflow")
check(not has_places(capacity_building(2, [], blocked=3), words([unit]), 1), "blocked places do not underflow")
check(not has_places(capacity_building(7, first, blocked=2), words([unit]), 1), "blocked places count toward capacity")

# Exercise both exits from the actual patched comparison. Parent identity is
# deliberately identical: stock would promote the outside soldier as well.
install_order_site(0x65736)
ctypes.memmove(native + 0x6573b, asm("mov eax, 1; ret"), 6)
ctypes.memmove(native + 0x6577f, asm("xor eax, eax; ret"), 3)
promotion = blob(asm(f"""
    push rbx
    push rsi
    push rdi
    push r15
    sub rsp, 0x28
    mov rbx, rcx
    mov rsi, rdx
    mov rdi, 1234
    mov r15, rdi
    mov rax, {native + 0x65736}
    call rax
    add rsp, 0x28
    pop r15
    pop rdi
    pop rsi
    pop rbx
    ret
"""))
promotes = ctypes.CFUNCTYPE(ctypes.c_uint8, ctypes.c_void_p, ctypes.c_void_p)(promotion)
for owner in [unit, first[0], 0]:
    node = peek(reservation_list([owner]))
    check(bool(promotes(node, unit)) == (owner == unit), "promote only entrant even with shared squad")

# Vehicle entry: run the real TransportHelper places check (fn_463ca0), which
# counts the distinct owners of admitted orders (+a8) other than the given
# units against the script's capacity (+70c). Only its vector growth and frees
# are fixtures.
ctypes.memmove(native + 0x463ca0, image.read(0x463ca0, 0x200), 0x200)
for at, target in [(0x463dd3, ctypes.cast(append_reservation, ctypes.c_void_p).value),
                   (0x463e26, blob(asm("ret"))), (0x463e93, blob(asm("ret")))]:
    relay = blob(b"\xff\x25\x00\x00\x00\x00" + struct.pack("<Q", target))
    ctypes.memmove(native + at, near_call(native + at, relay), 5)
vehicle_places = ctypes.CFUNCTYPE(ctypes.c_uint8, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t)(native + 0x463ca0)

def transport(capacity, owners):
    script = scratch(0x710)
    poke(script, 0x70c, capacity, 4)
    helper_vt = [0]*32
    helper_vt[0xe8//8] = native + 0x463ca0
    helper = scratch(0x108)
    poke(helper, 0, words(helper_vt))
    poke(helper, 0x28, script)
    poke(helper, 0x64, 1, 4)       # passenger seats exist, so +8a2 is not consulted
    poke(helper, 0xa8, reservation_list(owners))
    poke(helper, 0xb0, len(owners))
    return helper

# Boarding dispatcher (fn_43aab0): run its installed adapter at the native
# rsp+20 copied roster, r14 count, r13 order and rdi squad-AI ABI. Snapshot
# the loop's retained members and preserve guards outside the local array.
board_entry = install_order_site(0x43acf8)
board_trampoline = blob(asm(f"""
    push rbx
    push rbp
    push rsi
    push rdi
    push r13
    push r14
    sub rsp, 0xb8
    mov rbx, r9
    mov rsi, rcx
    mov r14, rdx
    mov rbp, rdx
    mov r13, r8
    mov rdi, qword ptr [rbx]
    mov qword ptr [rsp + 0xa0], 0x76543210
    mov qword ptr [rsp + 0x18], 0x76543210
    xor r9d, r9d
board_copy:
    cmp r9, rbp
    jae board_copied
    mov rax, qword ptr [rsi + r9*8]
    mov qword ptr [rsp + r9*8 + 0x20], rax
    inc r9
    jmp board_copy
board_copied:
    mov r10, {board_entry}
    call r10
    mov qword ptr [rbx + 8], r14
    mov rax, qword ptr [rsp + 0x18]
    mov qword ptr [rbx + 0x10], rax
    mov rax, qword ptr [rsp + 0xa0]
    mov qword ptr [rbx + 0x18], rax
    xor r9d, r9d
board_result:
    cmp r9, rbp
    jae board_done
    mov rax, qword ptr [rsp + r9*8 + 0x20]
    mov qword ptr [rbx + r9*8 + 0x20], rax
    inc r9
    jmp board_result
board_done:
    add rsp, 0xb8
    pop r14
    pop r13
    pop rdi
    pop rsi
    pop rbp
    pop rbx
    ret
"""))
board = ctypes.CFUNCTYPE(None, ctypes.c_void_p, ctypes.c_size_t,
                        ctypes.c_void_p, ctypes.c_void_p)(board_trampoline)
for board_mode in (0, 1):
    for marks in ([], [False]*4, [True]*4, [False, True, False, False],
                  [True, False, True, False], [False, False, False, True],
                  [True, "disabled", "deselected", False], [True, False]*8):
        members = [entity(mark, prone=True) for mark in marks]
        source = words(members)
        order = scratch(0x30)
        poke(order, 0x28, board_mode, 1)
        squad_ai = scratch(0x2a0)
        poke(squad_ai, 0x29e, 1, 1)
        output = scratch(0xa0)
        poke(output, 0, squad_ai)
        board(source, len(members), order, output)
        subset = any(m is True for m in marks) and not all(m is True for m in marks)
        expected = [m for m, mark in zip(members, marks) if mark is True] if subset else members
        label = f"vehicle dispatch mode={board_mode} marks={marks}"
        check(peek(output, 8) == len(expected), label + " count")
        check([peek(output, 0x20 + i*8) for i in range(len(expected))] == expected, label + " ordered members")
        check([peek(source, i*8) for i in range(len(members))] == members, label + " roster untouched")
        check(peek(output, 0x10) == peek(output, 0x18) == 0x76543210, label + " stack guards")
        check(peek(squad_ai, 0x29e, 1) == 0, label + " displaced posture reset")
        for member, mark in zip(members, marks):
            check(pin(member) == ((3, 0x7a5e) if subset and mark is not True else (0, 0)),
                  label + " prone squadmate pin")

# Run the actual native dispatcher, including collection and its per-human
# order loop. Only game services and allocation/order submission are fixtures.
# Both values of the order's +28 flag still create AiLoadToTransportOrder.
ctypes.memmove(native + 0x43aab0, image.read(0x43aab0, 0x40e), 0x40e)
install_order_site(0x43acf8)
requested_boarders = []

@ctypes.CFUNCTYPE(ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p,
                  ctypes.c_void_p, ctypes.c_uint8)
def record_transport_order(repository, member, vehicle, flag):
    requested_boarders.append((member, flag))
    return None  # No allocated reference; the native loop's null cleanup is safe.

copy_roster = blob(asm("push rdi; push rsi; mov rdi, rcx; mov rsi, rdx; "
                       "mov rcx, r8; rep movsb; pop rsi; pop rdi; ret"))
for at, target in [(0x43ab53, copy_roster),
                   (0x43ad6a, ctypes.cast(record_transport_order, ctypes.c_void_p).value),
                   (0x43ae08, blob(asm("xorps xmm0, xmm0; ret"))),
                   (0x43ae65, blob(asm("ret")))]:
    relay = blob(b"\xff\x25\x00\x00\x00\x00" + struct.pack("<Q", target))
    ctypes.memmove(native + at, near_call(native + at, relay), 5)
native_board = ctypes.CFUNCTYPE(None, ctypes.c_void_p, ctypes.c_void_p)(native + 0x43aab0)
return_self = blob(asm("mov rax, rcx; ret"))
return_field = blob(asm("mov rax, qword ptr [rcx + 0x110]; ret"))
for flag in (0, 1):
    members = [entity(mark, prone=True) for mark in (False, True, False, True)]
    roster = words(members)
    holder_vt = [0]*14
    holder_vt[0x68//8] = return_field
    holder = scratch(0x118)
    poke(holder, 0, words(holder_vt))
    poke(holder, 0x110, words([roster, roster + len(members)*8]))
    squad_vt = [0]*120
    squad_vt[0x3b8//8] = return_field
    squad_ai = scratch(0x2a0)
    poke(squad_ai, 0, words(squad_vt))
    poke(squad_ai, 0x110, holder)
    squad_entity = entity()
    owner_vt = [0]*32
    owner_vt[0x98//8] = blob(asm("mov eax, 1; ret"))
    owner_vt[0xb0//8] = return_field
    owner_vt[0x78//8] = return_field
    owner_facets = words([0, 0, 0, 0, 0, squad_ai])
    poke(squad_entity, 0, words(owner_vt))
    poke(squad_entity, 0x110, owner_facets)
    # The same field serves the native context->repository lookup.
    poke(owner_facets, 0, words([0, return_self]))
    poke(squad_ai, 0x10, words([0, 10, squad_entity]))
    poke(squad_ai, 0x29e, 1, 1)
    vehicle_vt = [0]*43
    vehicle_vt[0x150//8] = return_self
    vehicle_vt[0x98//8] = blob(asm("xor eax, eax; ret"))
    vehicle = words([words(vehicle_vt)])
    order = scratch(0x30)
    poke(order, 0x20, words([0, 10, vehicle]))
    poke(order, 0x28, flag, 1)
    for member in members:
        poke(peek(member, 0x110), 0x28, scratch(0xf0))
    requested_boarders.clear()
    native_board(squad_ai, order)
    check(requested_boarders == [(members[1], flag), (members[3], flag)],
          f"native transport dispatcher flag={flag} creates only selected soldiers' orders")
    check([peek(roster, i*8) for i in range(len(members))] == members,
          f"native transport dispatcher flag={flag} leaves original roster unchanged")
    check(pin(members[0]) == pin(members[2]) == (3, 0x7a5e),
          f"native transport dispatcher flag={flag} protects prone squadmates")

squad = [capacity_unit() for _ in range(5)]
check(not vehicle_places(transport(3, []), words(squad), 5), "stock whole-squad check rejects 5 with 3 seats")
check(vehicle_places(transport(6, [first[0]]), words(squad), 5), "stock check admits a squad that fits")
entry = install_order_site(0xfe823)
trampoline = blob(asm(f"""
    push r14
    push r15
    push rbx
    sub rsp, 0x20
    mov r14, r8
    mov rbx, r9
    mov r15, qword ptr [rbx]
    mov r8, r15
    mov rax, qword ptr [rcx]
    mov r10, {entry}
    call r10
    mov qword ptr [rbx], r15
    add rsp, 0x20
    pop rbx
    pop r15
    pop r14
    ret
"""))
vehicle_check = ctypes.CFUNCTYPE(ctypes.c_uint8, ctypes.c_void_p, ctypes.c_void_p,
                                 ctypes.c_void_p, ctypes.c_void_p)(trampoline)

def transport_state(unit):
    ai_vt = [0]*11
    ai_vt[0x50//8] = get_field
    ai = scratch(0x118)
    poke(ai, 0, words(ai_vt))
    poke(ai, 0x110, unit)
    return words([0, 0, words([0, 10, ai])])

admitted = []
for index, unit in enumerate(squad):
    copied = words(squad)
    count = words([5])
    allowed = bool(vehicle_check(transport(3, admitted), copied, transport_state(unit), count))
    check(allowed == (index < 3), f"vehicle seat for soldier {index}")
    check(peek(count) == 1 and peek(copied) == unit, "vehicle check and fallback cover the owner only")
    check([peek(copied, j*8) for j in range(1, 5)] == squad[1:], "vehicle copy tail untouched")
    if allowed:
        admitted.append(unit)
check(bool(vehicle_check(transport(3, admitted), words(squad), transport_state(admitted[0]), words([5]))),
      "a passenger's own admission is not counted against it")
copied, count = words(squad), words([5])
check(not vehicle_check(transport(3, []), copied, words([0, 0, 0]), count), "vehicle state without an owner stays native")
check(peek(count) == 5 and peek(copied) == squad[0], "no owner leaves the native squad and count")
copied, count = words(squad), words([0])
check(vehicle_check(transport(3, admitted), copied, transport_state(squad[4]), count), "count zero stays native")
check(peek(count) == 0 and peek(copied) == squad[0], "count zero leaves the copy alone")
# A state the squad itself runs (a script's or the board order's squad load)
# boards the whole squad, as stock.
squad_vt = [0]*32
squad_vt[0x98//8] = blob(asm("xor eax, eax; cmp edx, 0x10; sete al; ret"))
squad_owner = words([words(squad_vt)])
copied, count = words(squad), words([5])
check(not vehicle_check(transport(3, []), copied, transport_state(squad_owner), count),
      "a squad-run state checks the whole squad against the seats")
check(peek(count) == 5 and peek(copied) == squad[0], "a squad-run state leaves the native squad and count")
check(vehicle_check(transport(5, []), words(squad), transport_state(squad_owner), words([5])),
      "a squad-run state boards a squad that fits")

# Boarding phase (fn_fee10): the same check when each soldier reaches the
# vehicle, with the state in rbp and no fallback to adjust.
arrive = install_order_site(0xfef63)
arrive_trampoline = blob(asm(f"""
    push rbp
    sub rsp, 0x20
    mov rbp, r8
    mov r8, r9
    mov rax, qword ptr [rcx]
    mov r10, {arrive}
    call r10
    add rsp, 0x20
    pop rbp
    ret
"""))
arrive_check = ctypes.CFUNCTYPE(ctypes.c_uint8, ctypes.c_void_p, ctypes.c_void_p,
                                ctypes.c_void_p, ctypes.c_size_t)(arrive_trampoline)
admitted = []
for index, unit in enumerate(squad):
    allowed = bool(arrive_check(transport(3, admitted), words(squad), transport_state(unit), 5))
    check(allowed == (index < 3), f"vehicle arrival seat for soldier {index}")
    if allowed:
        admitted.append(unit)
check(not arrive_check(transport(3, []), words(squad), words([0, 0, 0]), 5),
      "vehicle arrival without an owner stays native")
check(not arrive_check(transport(3, []), words(squad), transport_state(squad_owner), 5),
      "a squad-run arrival checks the whole squad")

# Cursor (fn_c6440): one soldier of the squad is asked about, so the order is
# offered while a seat is free.
cursor = install_order_site(0xc653a)
cursor_trampoline = blob(asm(f"""
    sub rsp, 0x28
    mov rax, qword ptr [rcx]
    mov r10, {cursor}
    call r10
    add rsp, 0x28
    ret
"""))
cursor_check = ctypes.CFUNCTYPE(ctypes.c_uint8, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t)(cursor_trampoline)
strangers = [capacity_unit() for _ in range(3)]
check(cursor_check(transport(3, []), words(squad), 5), "vehicle cursor offers 5 into 3 seats")
check(cursor_check(transport(3, strangers[:2]), words(squad[:2]), 2), "vehicle cursor offers 2 into 1 free seat")
check(not cursor_check(transport(3, strangers), words(squad), 5), "vehicle cursor refuses a full vehicle")
check(cursor_check(transport(3, strangers), words(squad), 0), "vehicle cursor keeps an empty squad native")

# Order (fn_47740): the places check, then the transport's seats left (esi)
# less the squad's size (edi); a skip jumps to +47cfc. The host keeps the
# squads still unplaced at its rsp+20/+28 and the transports at rbp+6f/+77.
command = install_order_site(0x47c93)
command_epilogue = """
    mov dword ptr [rbx], esi
    add rsp, 0x38
    pop rbp
    pop rbx
    pop rdi
    pop rsi
    ret
"""
ctypes.memmove(native + 0x47cfc, asm("xor eax, eax" + command_epilogue), len(asm("xor eax, eax" + command_epilogue)))
command_trampoline = blob(asm(f"""
    push rsi
    push rdi
    push rbx
    push rbp
    sub rsp, 0x38
    mov rbx, r9
    mov esi, dword ptr [rbx]
    mov edi, r8d
    mov rbp, qword ptr [rbx + 8]
    mov r10, qword ptr [rbx + 0x10]
    mov qword ptr [rsp + 0x20], r10
    mov r10, qword ptr [rbx + 0x18]
    mov qword ptr [rsp + 0x28], r10
    mov rax, qword ptr [rcx]
    mov r10, {command}
    call r10
    mov eax, 1
""" + command_epilogue))
command_check = ctypes.CFUNCTYPE(ctypes.c_uint8, ctypes.c_void_p, ctypes.c_void_p,
                                 ctypes.c_size_t, ctypes.c_void_p)(command_trampoline)
command_cases = [
    # squad, capacity, passengers, seats left, squads waiting, last transport, taken, seats after, label
    (squad[:2], 3, [], 3, 3, False, True, 1, "a squad that fits takes its size"),
    (squad[:2], 3, [], 1, 1, False, False, 0, "a squad that does not fit tries the next transport"),
    (squad[:2], 3, [], 1, 2, True, False, 0, "a squad that does not fit leaves the seats to another squad"),
    (squad, 3, [], 3, 1, True, True, 0, "the last squad, too large for any transport, takes the last seats"),
    (squad[:2], 3, strangers[:2], 1, 1, True, True, 0, "the last squad takes the last seat left"),
    (squad, 3, strangers, 0, 1, True, False, 0, "a full vehicle skips"),
    (squad[:2], 3, [], 0, 1, True, False, 0, "no seats left in this order skips"),
    (squad, 3, [], 0, 1, True, True, 0, "an empty squad stays native"),
]
def command_cell(seats, waiting=1, last=True):
    host = scratch(0x80)
    transports = scratch(0x18)
    poke(host, 0x6f, transports)
    poke(host, 0x77, transports + (8 if last else 0x10))
    waiting_squads = scratch(0x20)
    return words([seats, host, waiting_squads, waiting_squads + 8*waiting])

for members, capacity, passengers, seats, waiting, last, taken, after, label in command_cases:
    size = 0 if label.startswith("an empty") else len(members)
    cell = command_cell(seats, waiting, last)
    answer = bool(command_check(transport(capacity, passengers), words(members), size, cell))
    check(answer == taken, "vehicle order: " + label)
    if taken:
        check(peek(cell, 0, 4) == after, "vehicle order seats after: " + label)

# A squad with marked soldiers is narrowed to them first: the check and the
# seats taken count only that subset, so subsets of different squads share a
# transport. The places check sees a retained soldier, including one already
# aboard a full vehicle. A subset larger than the seats left, as the last squad
# at the last transport, takes them all.
for marks, capacity, seated_indices, seats, taken, after in [
        ([False, True, False, False, False], 3, [], 3, True, 2),
        ([True, False, True, False, False], 3, [], 3, True, 1),
        ([False, True, True, True, True], 2, [], 2, True, 0),
        ([False, True, False], 1, [1], 1, True, 0),
        ([False, True, False], 1, [0], 0, False, 0),
        ([True, "disabled", "deselected"], 3, [], 3, True, 2)]:
    members = [capacity_unit() for _ in marks]
    for member, mark in zip(members, marks):
        selectable = peek(peek(member, 0x110), 0x50)
        poke(selectable, 0x30, int(mark is True or isinstance(mark, str)), 1)
        poke(selectable, 0x18, int(mark != "disabled"), 1)
        poke(peek(selectable, 0x28), 0x10, int(mark != "deselected"), 1)
    copied = words(members)
    cell = command_cell(seats)
    answer = bool(command_check(transport(capacity, [members[i] for i in seated_indices]), copied, len(members), cell))
    expected = [m for m, mark in zip(members, marks) if mark is True]
    check(answer == taken and (not taken or peek(cell, 0, 4) == after), f"vehicle subset seats {marks}")
    check([peek(copied, i*8) for i in range(len(expected))] == expected, f"vehicle subset candidates {marks}")
# Another squad's subset that would not fit whole tries the next transport.
members = [capacity_unit() for _ in range(4)]
for member, marked in zip(members, [True, True, True, False]):
    poke(peek(peek(member, 0x110), 0x50), 0x30, int(marked), 1)
check(not command_check(transport(3, []), words(members), len(members), command_cell(2, waiting=2)),
      "a subset that does not fit whole leaves the seats to another squad")

helper = transport(3, [])
remaining = command_cell(3, waiting=2, last=False)
for marks, seats_after in [([False, True, False, False], 2),
                           ([True, False, True, False], 0)]:
    members = [capacity_unit() for _ in marks]
    for member, marked in zip(members, marks):
        poke(peek(peek(member, 0x110), 0x50), 0x30, int(marked), 1)
    check(command_check(helper, words(members), len(members), remaining),
          "vehicle admits selected members from another squad")
    check(peek(remaining, 0, 4) == seats_after, "vehicle shares seats across selected squads")

# Leaving (fn_ff080): the exit slot (vt+c0, here a recorder answering from the
# helper's first byte) places passengers; a refusal jumps to phase 5 (+ff2cb)
# without the placement.
exit_seat = install_order_site(0xff289)
seat_epilogue = """
    add rsp, 0x20
    pop rbx
    pop rbp
    pop rsi
    ret
"""
ctypes.memmove(native + 0xff2cb, asm("mov eax, 2" + seat_epilogue), len(asm("mov eax, 2" + seat_epilogue)))
seat_record = scratch(0x20)
seat_slot = blob(asm(f"""
    mov r10, {seat_record}
    mov qword ptr [r10], rcx
    mov qword ptr [r10 + 8], rdx
    movzx eax, byte ptr [rsp + 0x28]
    mov qword ptr [r10 + 0x10], rax
    movzx eax, byte ptr [rcx]
    ret
"""))
seat_trampoline = blob(asm(f"""
    push rsi
    push rbp
    push rbx
    sub rsp, 0x20
    mov rsi, rcx
    mov rbp, {seat_slot}
    mov rbx, 0x5eed
    mov r10, {exit_seat}
    call r10
    mov eax, 1
""" + seat_epilogue))
seat_exit = ctypes.CFUNCTYPE(ctypes.c_uint32, ctypes.c_void_p, ctypes.c_void_p)(seat_trampoline)
for passenger, expected, label in ((1, 1, "a passenger is placed"), (0, 2, "a refused soldier ends in place")):
    helper = blob(bytes([passenger]), 0x10)
    owner = entity()
    check(seat_exit(helper, owner) == expected, "vehicle exit: " + label)
    check([peek(seat_record, i*8) for i in range(3)] == [helper, owner, 1],
          "vehicle exit asks the helper about the owner with the stock fifth argument: " + label)

# Unload to a point (fn_107600): a vehicle's passengers join the building
# branch's formation (+1079a5) in the member vector at [rbp-51]; the vector
# grows through +5a070 (here with one spare slot, so both paths run).
exit_point = install_order_site(0x1077b7)

@ctypes.CFUNCTYPE(None, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p)
def grow_members(vector, end, value):
    begin = peek(vector)
    old = [peek(begin, n) for n in range(0, end - begin, 8)] if begin else []
    array = words(old + [peek(value), 0])
    for offset, address in [(0, array), (8, array + 8*(len(old)+1)), (16, array + 8*(len(old)+2))]:
        poke(vector, offset, address)

grow_jump = b"\xff\x25\x00\x00\x00\x00" + struct.pack("<Q", ctypes.cast(grow_members, ctypes.c_void_p).value)
ctypes.memmove(native + 0x5a070, grow_jump, len(grow_jump))
point_epilogue = """
    add rsp, 0x28
    pop r15
    pop r14
    pop r13
    pop r12
    pop rdi
    pop rsi
    pop rbp
    pop rbx
    ret
"""
formation = asm("""
    mov qword ptr [rbp + 0x100], rbx
    mov qword ptr [rbp + 0x108], rsi
    mov eax, 2
""" + point_epilogue)
ctypes.memmove(native + 0x1079a5, formation, len(formation))
unload_order = blob(asm("mov eax, 0x1234; ret"))
point_trampoline = blob(asm(f"""
    push rbx
    push rbp
    push rsi
    push rdi
    push r12
    push r13
    push r14
    push r15
    sub rsp, 0x28
    mov rdi, rcx
    mov r12, rdx
    mov rbp, r8
    xor esi, esi
    mov rax, qword ptr [rdi]
    mov rcx, rdi
    mov r10, {exit_point}
    call r10
    cmp eax, 0x1234
    jne unexpected
    mov eax, 1
unexpected:
""" + point_epilogue))
unload_point = ctypes.CFUNCTYPE(ctypes.c_uint32, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p)(point_trampoline)

def passenger(alive=True, down=False):
    """A soldier whose facets +20 carry the building loop's liveness fields."""
    member = entity()
    state = scratch(0x180)
    poke(state, 0x178, int(down), 4)
    poke(state, 0x150, int(alive), 1)
    facets = scratch(0x60)
    poke(facets, 0x20, state)
    poke(member, 0x110, facets)
    return member

# The vehicle's flag test (vt+98) answers from its +8: an aircraft (2000) keeps
# the stock order, whose unload state drops the ropes.
vehicle_flags = blob(asm("xor eax, eax; test dword ptr [rcx + 8], edx; setnz al; ret"))
riders = [passenger(), passenger(down=True), passenger(alive=False, down=True), passenger()]
for label, seated, helper_ref, flags, expected, members in [
    ("passengers each get their own move", riders + [0], True, 0, 2, [riders[0], riders[1], riders[3]]),
    ("one passenger", riders[:1], True, 0, 2, riders[:1]),
    ("an empty vehicle stays native", [], True, 0, 1, None),
    ("an AI without a transport stays native", riders, False, 0, 1, None),
    ("an aircraft with passengers stays native", riders, True, 0x2000, 1, None),
    ("other flags still order passengers", riders[:1], True, 0x20, 2, riders[:1]),
]:
    vehicle = scratch(0x10)
    poke(vehicle, 0, words([0]*16 + [unload_order, 0, 0, vehicle_flags]))
    poke(vehicle, 8, flags, 4)
    array = words(seated)
    helper = scratch(0x120)
    poke(helper, 0x110, array)
    poke(helper, 0x118, array + 8*len(seated))
    ai = scratch(0x198)
    poke(ai, 0x190, words([0, 0, helper]) if helper_ref else 0)
    frame = scratch(0x200)
    rbp = frame + 0x80
    for offset in (-0x51, -0x49, -0x41, -0x39, -0x31, -0x29):
        poke(rbp, offset, 0xdead)
    answer = unload_point(vehicle, ai, rbp)
    check(answer == expected, "vehicle unload: " + label)
    if members is None:
        check(peek(rbp, -0x51) == 0xdead, "vehicle unload leaves the member vector: " + label)
    else:
        begin, end = peek(rbp, -0x51), peek(rbp, -0x49)
        check([peek(begin, n) for n in range(0, end - begin, 8)] == members, "vehicle unload members: " + label)
        check(peek(rbp, 0x100) == end and peek(rbp, 0x108) == 0, "vehicle unload joins with rbx = end, rsi = 0: " + label)
        check([peek(rbp, o) for o in (-0x39, -0x31, -0x29)] == [0, 0, 0], "vehicle unload empties the positions: " + label)
        check([peek(array, i*8) for i in range(len(seated))] == seated, "vehicle unload leaves the passengers: " + label)

# AiUtils' squad-transport query (reference 0x111560), run with its tail call
# patched: the command menu sees the transport only while no member is on foot.
ctypes.memmove(native + 0x111560, image.read(0x111560, 0x52), 0x52)
install_order_site(0x111598)
transport_query = ctypes.CFUNCTYPE(ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p)(native + 0x111560)
ai_vt = [0] * 0x80
ai_vt[0x3d0 // 8] = blob(asm("mov rax, qword ptr [rcx + 8]; ret"))
ai_vt[0x3b8 // 8] = blob(asm("mov rax, qword ptr [rcx + 0x10]; ret"))
ai_vt = words(ai_vt)
holder_vt = words([0]*13 + [blob(asm("mov rax, qword ptr [rcx + 8]; ret"))])
squad_vt = [0] * 32
squad_vt[0x98 // 8] = blob(asm("xor eax, eax; cmp edx, 0x10; sete al; ret"))
squad_vt[0xb0 // 8] = STUB_FACETS
squad_vt = words(squad_vt)
heli = scratch(0x10)
for label, transport_ref, marks, expected in [
    ("no transport", 0, ["disabled"], 0),
    ("every member aboard", heli, ["disabled", "disabled"], heli),
    ("one member on foot", heli, ["disabled", False, "disabled"], 0),
    ("null members skipped", heli, [None, "disabled"], heli),
    ("no members", heli, [], heli),
]:
    members = [0 if mark is None else entity(mark) for mark in marks]
    vector = words([0, 0])
    array = words(members)
    poke(vector, 0, array)
    poke(vector, 8, array + 8*len(members))
    holder = words([holder_vt, vector])
    ai = words([ai_vt, transport_ref, holder])
    squad = scratch(0x120)
    poke(squad, 0, squad_vt)
    poke(squad, 0x110, words([0]*5 + [ai]))
    check((transport_query(0, squad) or 0) == expected, "vehicle transport query: " + label)

print(f"Order hook regressions: {failures} failures")
sys.exit(bool(failures))
