import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { AttestationChecker } from "../src/components/AttestationChecker";
import type { AttestationReport } from "../src/core/client";

function makeVerifiedReport(): AttestationReport {
  return {
    overall: "verified",
    endpoint: "https://api.texasinference.ai/v1",
    checkedAt: "2026-12-17T18:00:00Z",
    summary: "All 4 hardware and encryption checks passed.",
    steps: [
      {
        id: "no_plaintext_leaves_device",
        label: "No plaintext leaves device",
        status: "verified",
        detail: "Client-side key encapsulation boundary active.",
      },
      {
        id: "nvidia_attestation",
        label: "NVIDIA attestation",
        status: "verified",
        detail: "Blackwell CC GPU quote verified.",
      },
      {
        id: "tdx_attestation",
        label: "TDX attestation",
        status: "verified",
        detail: "Intel TDX Quote v4 verified.",
      },
      {
        id: "worker_attestation",
        label: "Worker attestation",
        status: "verified",
        detail: "Admitted worker and signed model manifest verified.",
      },
    ],
  };
}

function makeLocalDevReport(): AttestationReport {
  return {
    overall: "local_dev",
    endpoint: "http://127.0.0.1:8000/v1",
    checkedAt: "2026-12-17T18:00:00Z",
    summary:
      "Local dev endpoint returned HTTP 404 for /v1/attestation. Hardware attestation is not active.",
    steps: [
      {
        id: "no_plaintext_leaves_device",
        label: "No plaintext leaves device",
        status: "unverified",
        detail: "Direct loopback HTTP without client-side key encapsulation.",
      },
      {
        id: "nvidia_attestation",
        label: "NVIDIA attestation",
        status: "unverified",
        detail: "Local dev endpoint has no NVIDIA CC GPU quote.",
      },
      {
        id: "tdx_attestation",
        label: "TDX attestation",
        status: "unverified",
        detail: "Local dev endpoint has no Intel TDX Quote v4.",
      },
      {
        id: "worker_attestation",
        label: "Worker attestation",
        status: "unverified",
        detail: "Local dev endpoint has no admitted worker manifest.",
      },
    ],
  };
}

describe("AttestationChecker", () => {
  afterEach(cleanup);

  it("renders collapsed by default and toggles open to show all 4 explicit checks", async () => {
    const onVerify = vi.fn().mockResolvedValue(makeLocalDevReport());
    render(<AttestationChecker onVerify={onVerify} />);

    const toggle = await screen.findByRole("button", { name: /Local Dev/i });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(screen.getByTestId("attestation-tally")).toHaveTextContent("0/4");
    expect(screen.queryByRole("region", { name: "Live security attestation" })).toBeNull();

    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByRole("region", { name: "Live security attestation" })).toBeInTheDocument();
    expect(screen.getByText("No plaintext leaves device")).toBeInTheDocument();
    expect(screen.getByText("NVIDIA attestation")).toBeInTheDocument();
    expect(screen.getByText("TDX attestation")).toBeInTheDocument();
    expect(screen.getByText("Worker attestation")).toBeInTheDocument();
    expect(screen.getByTestId("attestation-summary")).toHaveTextContent("HTTP 404");

    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("region", { name: "Live security attestation" })).toBeNull();
  });

  it("shows green Verified only when all 4 checks pass", async () => {
    const onVerify = vi.fn().mockResolvedValue(makeVerifiedReport());
    render(<AttestationChecker onVerify={onVerify} />);

    const toggle = await screen.findByRole("button", { name: /Verified/i });
    expect(toggle.className).toContain("text-ok");
    expect(screen.getByTestId("attestation-tally")).toHaveTextContent("4/4");

    fireEvent.click(toggle);
    for (const id of [
      "no_plaintext_leaves_device",
      "nvidia_attestation",
      "tdx_attestation",
      "worker_attestation",
    ]) {
      expect(screen.getByTestId(`attestation-step-${id}`)).toHaveAttribute(
        "data-status",
        "verified",
      );
    }
  });

  it("never shows Verified when only a subset of checks pass", async () => {
    const partial: AttestationReport = {
      ...makeVerifiedReport(),
      overall: "verified",
      steps: makeVerifiedReport().steps.map((step, i) =>
        i >= 2 ? { ...step, status: "unverified", detail: "Missing quote." } : step,
      ),
    };
    render(<AttestationChecker initialReport={partial} autoVerify={false} />);

    const toggle = screen.getByRole("button", { name: /Not Attested/i });
    expect(toggle.className).not.toContain("text-ok");
    expect(screen.getByTestId("attestation-tally")).toHaveTextContent("2/4");
  });

  it("runs live re-verification via the Verify button and handles both success and error", async () => {
    const onVerify = vi
      .fn<() => Promise<AttestationReport>>()
      .mockResolvedValueOnce(makeLocalDevReport())
      .mockResolvedValueOnce(makeVerifiedReport())
      .mockRejectedValueOnce(new Error("TLS handshake failed"));

    render(<AttestationChecker onVerify={onVerify} />);

    const toggle = await screen.findByRole("button", { name: /Local Dev/i });
    fireEvent.click(toggle);

    const verifyBtn = screen.getByRole("button", { name: /^Verify$/i });
    fireEvent.click(verifyBtn);

    await waitFor(() => {
      expect(screen.getByTestId("attestation-tally")).toHaveTextContent("4/4");
    });
    expect(screen.getByRole("button", { name: /Verified/i }).className).toContain("text-ok");

    fireEvent.click(screen.getByRole("button", { name: /^Verify$/i }));

    await waitFor(() => {
      expect(screen.getByRole("button", { name: /Check Failed/i })).toBeInTheDocument();
    });
    expect(screen.getByTestId("attestation-summary")).toHaveTextContent("TLS handshake failed");
    expect(screen.getByTestId("attestation-tally")).toHaveTextContent("0/4");
    expect(onVerify).toHaveBeenCalledTimes(3);
  });

  it("never shows green Verified for cleartext HTTP or loopback endpoints even if report claims verified", () => {
    const spoofedLoopback: AttestationReport = {
      ...makeVerifiedReport(),
      overall: "verified",
      endpoint: "http://127.0.0.1:8000/v1",
    };
    render(<AttestationChecker initialReport={spoofedLoopback} autoVerify={false} />);

    const toggle = screen.getByRole("button", { name: /Not Attested/i });
    expect(toggle.className).not.toContain("text-ok");
  });

  it("never shows green Verified when canonical step IDs are missing or duplicated", () => {
    const verified = makeVerifiedReport();
    const nvidia = verified.steps.find((s) => s.id === "nvidia_attestation");
    if (!nvidia) throw new Error("expected nvidia_attestation step");
    const duplicatedSteps: AttestationReport = {
      ...verified,
      overall: "verified",
      steps: [nvidia, ...verified.steps.slice(1)],
    };
    render(<AttestationChecker initialReport={duplicatedSteps} autoVerify={false} />);

    const toggle = screen.getByRole("button", { name: /Not Attested/i });
    expect(toggle.className).not.toContain("text-ok");
  });

  it("resets stale green badge immediately and re-verifies when endpointKey changes", async () => {
    let resolveSecond!: (report: AttestationReport) => void;
    const secondPromise = new Promise<AttestationReport>((resolve) => {
      resolveSecond = resolve;
    });
    const onVerify = vi
      .fn<() => Promise<AttestationReport>>()
      .mockResolvedValueOnce(makeVerifiedReport())
      .mockReturnValueOnce(secondPromise);

    const { rerender } = render(
      <AttestationChecker onVerify={onVerify} endpointKey="cloud:key-1" />,
    );

    const verifiedToggle = await screen.findByRole("button", { name: /Verified/i });
    expect(verifiedToggle.className).toContain("text-ok");
    expect(screen.getByTestId("attestation-tally")).toHaveTextContent("4/4");

    // Switching endpoint/key MUST clear the stale green badge immediately while re-verifying.
    rerender(
      <AttestationChecker onVerify={onVerify} endpointKey="local:http://127.0.0.1:8001/v1" />,
    );

    const checkingToggle = screen.getByRole("button", { name: /Verifying/i });
    expect(checkingToggle.className).not.toContain("text-ok");
    expect(screen.getByTestId("attestation-tally")).toHaveTextContent("0/4");
    expect(onVerify).toHaveBeenCalledTimes(2);

    resolveSecond(makeLocalDevReport());
    const localToggle = await screen.findByRole("button", { name: /Local Dev/i });
    expect(localToggle.className).not.toContain("text-ok");
    expect(screen.getByTestId("attestation-tally")).toHaveTextContent("0/4");
  });
});
