# AWS lab hosts

The AWS account `kiln-e2e` provides bare-metal hosts for benchmarks on server processors, and for
tests that need hardware which the other lab hosts lack. A host exists only during a run.
[Decision 0159](../../../docs/decisions/0159-test-environments.md) explains the choice.

This directory contains the permanent resources, as an [OpenTofu](https://opentofu.org)
configuration. It starts no host.

| Host | Instance type | Processor | Price per hour, 26 December 2026 |
|---|---|---|---:|
| `intel` | `m7i.metal-24xl` | Intel Sapphire Rapids, 96 vCPUs | $4.84 |
| `amd` | `c8a.metal-24xl` | AMD EPYC 9R45 (Zen 5), 96 vCPUs | $5.17 |
| `arm` | `c7g.metal` | AWS Graviton3, 64 vCPUs | $2.31 |
| `gpu` | `g4dn.metal` | Intel Xeon, 96 vCPUs, 8 NVIDIA T4 GPUs | $7.82 |

The prices are for on-demand instances in `us-east-2`, without the disk. Spot instances cost about a
third, and `cargo xtask` uses only these.

## Files

| File | Contents |
|---|---|
| `hosts.tf` | a launch template for each host, with Debian 13 and SSH access for root |
| `network.tf` | the firewall: SSH from one address, and all traffic between hosts |
| `access.tf` | the IAM user of the lab tools |
| `expiry.tf`, `expiry.py` | a function that terminates hosts older than 8 hours, every 15 minutes |
| `budget.tf` | email alerts at 50% and 100% of $100 per month |
| `state.tf` | the bucket for the state of OpenTofu |
| `organization-policy.json` | a copy of the policy `KilnE2eEc2Limits`, for reference |

## Names

The names of the maintainers' account are the defaults of two variables in `variables.tf`:

| Variable | Default | Meaning |
|---|---|---|
| `project` | `kiln-e2e` | the start of all resource names, the tag `Project`, and the AWS profile with administrator access |
| `state_bucket` | `konradasb-kiln-e2e-tfstate` | the bucket for the state |

For another account, set both in `terraform.tfvars`, and set `ssh_public_key_file` to
`~/.ssh/PROJECT.pub`. `cargo xtask` reads the name of the project from the environment variable
`KILN_AWS_PROJECT`, with the same default. It uses the profile `PROJECT-lab`, the launch templates
`PROJECT-intel`, `PROJECT-amd` and `PROJECT-arm`, and the SSH key `~/.ssh/PROJECT`.

The rest of this document uses the default names.

## Cost limits

- **Guard.** `cargo xtask` terminates each host at the end of its task, from a separate process.
- **Expiry.** The function in `expiry.tf` terminates each instance of the account after 8 hours,
  even if the host or the development machine has failed.
- **Permissions.** The IAM user `kiln-e2e-lab` starts hosts only from the launch templates, and
  terminates only hosts with the tag `Project=kiln-e2e`.
- **Organization policy.** The account can start only the four instance types, and only in
  `us-east-2`. The policy belongs to the management account, so an administrator of `kiln-e2e`
  cannot change it. A new instance type requires a change of the policy first.
- **Quotas.** A quota of 96 vCPUs permits one x86-64 host at a time. Spot and on-demand instances
  have separate quotas, and so do instances with a GPU.
- **Budget.** AWS updates cost data only a few times a day, so the alerts are the last safeguard.

## First apply

The commands use the profile `kiln-e2e`, which has administrator access.

1. Create the SSH key, without a passphrase, because the lab tools run unattended:

   ```bash
   ssh-keygen -t ed25519 -N '' -C kiln-e2e -f ~/.ssh/kiln-e2e
   ```

2. Create `terraform.tfvars`, which Git ignores. It also contains [other names](#names), if any:

   ```hcl
   alert_email = "you@example.com"
   ```

3. Apply the configuration with a local state, then move the state to the new bucket:

   ```bash
   printf 'terraform {\n  backend "local" {}\n}\n' > backend_override.tf
   tofu init && tofu apply
   rm backend_override.tf
   tofu init -migrate-state
   rm terraform.tfstate*
   ```

4. Create the access key of the lab tools, and enter it in the profile `kiln-e2e-lab`. The key is
   not part of the configuration, because the state would contain the secret:

   ```bash
   aws iam create-access-key --profile kiln-e2e --user-name kiln-e2e-lab
   aws configure --profile kiln-e2e-lab
   ```

Later changes need only `tofu apply`. Run it also when the public address of the development machine
changes, because the firewall admits only that address.

## Commands without `xtask`

```bash
export AWS_PROFILE=kiln-e2e-lab AWS_REGION=us-east-2

# Start a spot instance. Omit the market options for an on-demand instance.
aws ec2 run-instances --launch-template LaunchTemplateName=kiln-e2e-arm \
  --instance-market-options MarketType=spot

# List the hosts.
aws ec2 describe-instances --filters Name=tag:Project,Values=kiln-e2e \
  Name=instance-state-name,Values=pending,running \
  --query 'Reservations[].Instances[].[InstanceId,InstanceType,PublicIpAddress,LaunchTime]' \
  --output table

aws ec2 terminate-instances --instance-ids i-0123456789abcdef0
```
