"""Terminates the instances of the account that exceed the maximum age.

The function ignores tags. The account contains only lab hosts, and an instance
without tags costs as much as one with them.
"""

import os
from datetime import datetime, timedelta, timezone

STATES_WITH_COST = ["pending", "running", "stopping", "stopped"]


def expired(reservations, now, maximum_age):
    """Returns the IDs of the instances that were launched before the limit."""
    return [
        instance["InstanceId"]
        for reservation in reservations
        for instance in reservation["Instances"]
        if now - instance["LaunchTime"] > maximum_age
    ]


def handler(_event, _context):
    import boto3  # Only the Lambda runtime provides this module.

    ec2 = boto3.client("ec2")
    pages = ec2.get_paginator("describe_instances").paginate(
        Filters=[{"Name": "instance-state-name", "Values": STATES_WITH_COST}]
    )
    reservations = [reservation for page in pages for reservation in page["Reservations"]]
    maximum_age = timedelta(hours=float(os.environ["MAXIMUM_HOST_HOURS"]))
    instances = expired(reservations, datetime.now(timezone.utc), maximum_age)
    # One request per instance, so that a failure does not protect the others.
    failures = []
    for instance in instances:
        try:
            ec2.terminate_instances(InstanceIds=[instance])
            print(f"terminated {instance}")
        except Exception as error:
            failures.append(f"{instance}: {error}")
    if failures:
        raise RuntimeError("; ".join(failures))
    return {"terminated": instances}
